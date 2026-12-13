use std::sync::Arc;
use axum::extract::{Path, State};
use axum::Json;
use axum::http::StatusCode;
use jiff::civil::{DateTime as CivilDateTime, Time as CivilTime, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use tracing::{info, warn};
use crate::{db, email, scheduler};
use crate::models::{AddScheduleRequest, AppState, ScheduleResponse};

pub async fn list_schedules(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Vec<ScheduleResponse>>, (StatusCode, String)> {
    let db = state.db.lock().map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "DB lock failed".to_string(),
        )
    })?;
    let schedules =
        db::get_schedules(&db).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut response = Vec::new();
    for s in schedules {
        let parts: Vec<&str> = s.cron_expression.split_whitespace().collect();
        if parts.len() >= 5 {
            if let (Ok(minute), Ok(hour)) = (parts[1].parse::<i8>(), parts[2].parse::<i8>()) {
                let now = ZonedDateTime::now();
                if let Ok(time) = CivilTime::new(hour, minute, 0, 0) {
                    let dt = CivilDateTime::from_parts(now.date(), time);
                    if let Ok(local_dt) = TimeZone::system()
                        .to_ambiguous_zoned_datetime(dt)
                        .unambiguous()
                    {
                        response.push(ScheduleResponse {
                            id: s.id.unwrap_or_default(),
                            time: local_dt
                                .timestamp()
                                .display_with_offset(local_dt.offset())
                                .to_string(),
                            active: s.active,
                            schedule_type: s.schedule_type,
                            cron_expression: s.cron_expression.clone(),
                            timezone: s.timezone.clone(),
                            category_ids: s.category_ids.clone(),
                            override_to_email: s.override_to_email.clone(),
                            fetch_since_hours_override: s.fetch_since_hours_override,
                        });
                        continue;
                    }
                }
            }
        }

        warn!(
            "Skipping invalid/unparseable schedule cron: {}",
            s.cron_expression
        );
    }

    Ok(Json(response))
}

pub async fn add_schedule(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AddScheduleRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let cron_expression = build_cron_expression(&payload)?;
    let override_to_email = validate_override_email(payload.override_to_email)?;
    let fetch_since_hours_override = validate_fetch_since_hours_override(
        &payload.schedule_type,
        payload.fetch_since_hours_override,
    )?;

    info!(
        "Converting {} {:02}:{:02} -> Cron {}",
        payload.timezone, payload.hour, payload.minute, cron_expression
    );

    {
        let db = state.db.lock().map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB lock failed".to_string(),
            )
        })?;
        db::add_schedule(
            &db,
            &cron_expression,
            &payload.schedule_type,
            &payload.timezone,
            &payload.category_ids,
            override_to_email.as_deref(),
            fetch_since_hours_override,
        )
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }

    if let Some(value) = restart_schedule(state).await {
        return value;
    }

    Ok(StatusCode::CREATED)
}

pub async fn update_schedule(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(payload): Json<AddScheduleRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let cron_expression = build_cron_expression(&payload)?;
    let override_to_email = validate_override_email(payload.override_to_email)?;
    let fetch_since_hours_override = validate_fetch_since_hours_override(
        &payload.schedule_type,
        payload.fetch_since_hours_override,
    )?;

    {
        let db = state.db.lock().map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB lock failed".to_string(),
            )
        })?;
        db::update_schedule(
            &db,
            id,
            &cron_expression,
            &payload.schedule_type,
            &payload.timezone,
            &payload.category_ids,
            override_to_email.as_deref(),
            fetch_since_hours_override,
        )
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }

    if let Some(value) = restart_schedule(state).await {
        return value;
    }

    Ok(StatusCode::OK)
}

fn build_cron_expression(payload: &AddScheduleRequest) -> Result<String, (StatusCode, String)> {
    let tz = TimeZone::get(&payload.timezone)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("Invalid timezone: {}", e)))?;

    let now_in_tz = Timestamp::now().to_zoned_datetime(tz.clone());

    let hour = i8::try_from(payload.hour)
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid time".to_string()))?;
    let minute = i8::try_from(payload.minute)
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid time".to_string()))?;
    let target_time = CivilTime::new(hour, minute, 0, 0)
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid time".to_string()))?;
    let target_time_in_tz = tz
        .to_zoned_datetime(CivilDateTime::from_parts(now_in_tz.date(), target_time))
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid time".to_string()))?;

    let server_tz = TimeZone::system();
    let target_in_server = target_time_in_tz.with_time_zone(server_tz.clone());

    let server_hour = target_in_server.hour();
    let server_minute = target_in_server.minute();

    let cron_expression = match payload.frequency.as_str() {
        "weekly" => {
            let day = payload
                .day_of_week
                .ok_or((StatusCode::BAD_REQUEST, "Missing day of week".to_string()))?;
            let day_i8 = i8::try_from(day)
                .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid day of week".to_string()))?;
            let target_weekday = Weekday::from_monday_zero_offset(day_i8)
                .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid day of week".to_string()))?;
            let mut current = target_time_in_tz;
            while current.weekday() != target_weekday {
                current = current
                    .checked_add(1.day())
                    .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid date".to_string()))?;
            }
            let target_in_server = current.with_time_zone(server_tz);
            format!(
                "0 {} {} * * {}",
                target_in_server.minute(),
                target_in_server.hour(),
                target_in_server.weekday().to_sunday_zero_offset()
            )
        }
        "monthly" => {
            let day = payload
                .day_of_month
                .ok_or((StatusCode::BAD_REQUEST, "Missing day of month".to_string()))?;
            let day_i8 = i8::try_from(day).map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    "Invalid day of month for current month".to_string(),
                )
            })?;
            let candidate = target_time_in_tz
                .date()
                .with()
                .day(day_i8)
                .build()
                .map_err(|_| {
                    (
                        StatusCode::BAD_REQUEST,
                        "Invalid day of month for current month".to_string(),
                    )
                })?;
            let dt = tz
                .to_zoned_datetime(CivilDateTime::from_parts(candidate, target_time_in_tz.time()))
                .map_err(|_| {
                    (
                        StatusCode::BAD_REQUEST,
                        "Invalid day of month for current month".to_string(),
                    )
                })?;
            let target_in_server = dt.with_time_zone(server_tz);
            format!(
                "0 {} {} {} * *",
                target_in_server.minute(),
                target_in_server.hour(),
                target_in_server.day()
            )
        }
        _ => {
            format!("0 {} {} * * *", server_minute, server_hour)
        }
    };

    Ok(cron_expression)
}

fn validate_fetch_since_hours_override(
    schedule_type: &str,
    fetch_since_hours_override: Option<i32>,
) -> Result<Option<i32>, (StatusCode, String)> {
    match fetch_since_hours_override {
        Some(value) if value <= 0 => Err((
            StatusCode::BAD_REQUEST,
            "fetch_since_hours_override must be greater than 0".to_string(),
        )),
        Some(_) if schedule_type != "rss" => Err((
            StatusCode::BAD_REQUEST,
            "fetch_since_hours_override is only supported for rss schedules".to_string(),
        )),
        value => Ok(value),
    }
}

fn validate_override_email(
    override_to_email: Option<String>,
) -> Result<Option<String>, (StatusCode, String)> {
    match override_to_email {
        Some(email) => {
            let trimmed = email.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                email::normalize_recipient_list(trimmed, "override")
                    .map(Some)
                    .map_err(|_| {
                        (
                            StatusCode::BAD_REQUEST,
                            "Invalid override email list".to_string(),
                        )
                    })
            }
        }
        None => Ok(None),
    }
}

pub async fn delete_schedule(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, (StatusCode, String)> {
    {
        let db = state.db.lock().map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB lock failed".to_string(),
            )
        })?;
        db::delete_schedule(&db, id)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }

    if let Some(value) = restart_schedule(state).await {
        return value;
    }

    Ok(StatusCode::NO_CONTENT)
}

async fn restart_schedule(
    state: Arc<AppState>,
) -> Option<Result<StatusCode, (StatusCode, String)>> {
    {
        let mut sched = state.scheduler.lock().await;
        if let Err(e) = sched.shutdown().await {
            warn!("Failed to shutdown previous scheduler: {}", e);
        }
        match scheduler::init_scheduler(state.db.clone()).await {
            Ok(new_sched) => *sched = new_sched,
            Err(e) => {
                tracing::error!("Failed to restart scheduler: {}", e);
                return Some(Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to restart scheduler".to_string(),
                )));
            }
        }
    };
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_req() -> AddScheduleRequest {
        AddScheduleRequest {
            hour: 9,
            minute: 30,
            timezone: "UTC".to_string(),
            schedule_type: "rss".to_string(),
            frequency: "daily".to_string(),
            day_of_week: None,
            day_of_month: None,
            category_ids: vec![],
            override_to_email: None,
            fetch_since_hours_override: None,
        }
    }

    #[test]
    fn test_build_cron_expression_daily_weekly_monthly_and_errors() {
        let daily = base_req();
        let daily_cron = build_cron_expression(&daily).unwrap();
        assert_eq!(daily_cron.split_whitespace().count(), 6);
        assert!(daily_cron.ends_with("* * *"));

        let mut weekly = base_req();
        weekly.frequency = "weekly".to_string();
        assert!(build_cron_expression(&weekly).is_err());

        weekly.day_of_week = Some(99);
        assert!(build_cron_expression(&weekly).is_err());

        weekly.day_of_week = Some(2);
        let weekly_cron = build_cron_expression(&weekly).unwrap();
        assert_eq!(weekly_cron.split_whitespace().count(), 6);

        let mut monthly = base_req();
        monthly.frequency = "monthly".to_string();
        assert!(build_cron_expression(&monthly).is_err());

        monthly.day_of_month = Some(32);
        assert!(build_cron_expression(&monthly).is_err());

        monthly.day_of_month = Some(15);
        let monthly_cron = build_cron_expression(&monthly).unwrap();
        assert_eq!(monthly_cron.split_whitespace().count(), 6);

        let mut bad_tz = base_req();
        bad_tz.timezone = "Not/ATimezone".to_string();
        assert_eq!(build_cron_expression(&bad_tz).unwrap_err().0, StatusCode::BAD_REQUEST);

        let mut bad_hour = base_req();
        bad_hour.hour = 25;
        assert_eq!(build_cron_expression(&bad_hour).unwrap_err().0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn test_validate_fetch_since_hours_override() {
        assert_eq!(validate_fetch_since_hours_override("rss", None).unwrap(), None);
        assert_eq!(validate_fetch_since_hours_override("rss", Some(12)).unwrap(), Some(12));
        assert_eq!(validate_fetch_since_hours_override("read_it_later", None).unwrap(), None);

        assert_eq!(
            validate_fetch_since_hours_override("rss", Some(0)).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_fetch_since_hours_override("rss", Some(-3)).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_fetch_since_hours_override("read_it_later", Some(6)).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn test_validate_override_email() {
        assert_eq!(validate_override_email(None).unwrap(), None);
        assert_eq!(validate_override_email(Some("   ".to_string())).unwrap(), None);
        assert_eq!(
            validate_override_email(Some(" a@example.com , b@example.com ".to_string())).unwrap(),
            Some("a@example.com, b@example.com".to_string())
        );
        assert_eq!(
            validate_override_email(Some("not-an-email".to_string())).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
    }
}

