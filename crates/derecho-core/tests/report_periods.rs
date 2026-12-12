use derecho_core::storage::{
    migrations::apply_migrations,
    query::{ReportFilter, SiteReport, query_fleet_overview, query_site_report_auto},
};
use rusqlite::{Connection, params};

const DAY: i64 = 1_735_689_600;

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    apply_migrations(&db).unwrap();
    db
}

fn traffic(db: &Connection, hour: i64, browser: i64, server: i64) {
    db.execute(
        "INSERT INTO stats_hourly(site_id,hour_ts,path,pageviews,js_only_views,server_only_views)
        VALUES ('x',?1,'/',?2+?3,?2,?3)",
        params![hour, browser, server],
    )
    .unwrap();
    for n in 0..browser + server {
        let source = if n < browser { "js" } else { "server" };
        db.execute(
            "INSERT INTO raw_events(site_id,ts,visitor_hash,path,status,traffic_kind,source)
            VALUES ('x',?1,?2,'/',200,'human',?3)",
            params![hour + 600, n.to_be_bytes(), source],
        )
        .unwrap();
    }
}

fn report(db: &Connection, from: i64, to: i64) -> SiteReport {
    query_site_report_auto(db, "x", from, to, 20, &ReportFilter::default(), &[]).unwrap()
}

#[test]
fn inclusive_utc_dates_keep_midnight_and_previous_period_separate() {
    for days in [1, 7] {
        let db = fixture();
        traffic(&db, DAY - 3600, 2, 0);
        traffic(&db, DAY, 1, 4);
        let end = DAY + days * 86400 - 1;
        let r = report(&db, DAY, end);
        assert!(r.readership.has_browser);
        assert_eq!((r.overview.from_ts, r.overview.pageviews), (DAY, 1));
        let prev = r.previous.unwrap();
        assert_eq!(
            (prev.from_ts, prev.to_ts, prev.pageviews),
            (DAY - days * 86400, DAY - 1, 2)
        );
        let cards = query_fleet_overview(&db, &["x".into()], DAY, end)
            .unwrap()
            .0;
        assert_eq!(cards[0].overview.pageviews, 1);
        let filtered = query_site_report_auto(
            &db,
            "x",
            DAY,
            end,
            20,
            &ReportFilter {
                page: Some("/".into()),
                ..Default::default()
            },
            &[],
        )
        .unwrap();
        assert_eq!(filtered.overview.pageviews, 1);
    }
}

#[test]
fn rolling_hours_keep_exact_bucket_count() {
    let db = fixture();
    for end in [DAY, DAY + 1234] {
        let r = report(&db, end - 86400, end);
        assert_eq!(r.overview.from_ts, DAY - 23 * 3600);
        assert_eq!(r.previous.unwrap().to_ts, r.overview.from_ts - 1);
    }
}

#[test]
fn only_browser_views_can_move_a_verified_page_comparison() {
    for (previous, expected) in [(10, None), (20, Some("down")), (5, Some("up"))] {
        let db = fixture();
        traffic(&db, DAY - 7200, previous, 90);
        traffic(&db, DAY + 7200, 10, 0);
        let r = report(&db, DAY - 1, DAY + 86399);
        assert_eq!(r.changes.first().map(|c| c.direction.as_str()), expected);
    }
}

#[test]
fn verified_referrers_compare_sessions_in_the_same_hour_buckets() {
    let db = fixture();
    for hour in [DAY - 3600, DAY] {
        traffic(&db, hour, 5, 0);
    }
    db.execute_batch("INSERT INTO sessions(site_id,visitor_hash,started_ts,last_ts,entry_path,exit_path,referrer_host)
        SELECT site_id,visitor_hash,ts,ts,path,path,'example.org' FROM raw_events;").unwrap();
    let r = report(&db, DAY - 1800, DAY + 84600);
    assert_eq!(r.top_referrers[0].hits, 5);
    assert!(r.changes.is_empty(), "{:?}", r.changes);
}

#[test]
fn missing_browser_history_is_not_a_drop_or_a_new_referrer() {
    let db = fixture();
    traffic(&db, DAY - 3600, 30, 0);
    traffic(&db, DAY, 30, 0);
    traffic(&db, DAY + 3600, 10, 0);
    db.execute_batch("DELETE FROM raw_events WHERE ts < 1735693200;
        INSERT INTO sessions(site_id,visitor_hash,started_ts,last_ts,entry_path,exit_path,referrer_host)
        SELECT site_id,visitor_hash,ts,ts,path,path,'example.org' FROM raw_events;").unwrap();
    let r = report(&db, DAY, DAY + 86399);
    assert_eq!(r.overview.pageviews, 40);
    assert_eq!(r.top_pages[0].pageviews, 10);
    assert!(r.changes.is_empty(), "{:?}", r.changes);
}

#[test]
fn capture_mode_switch_is_not_a_decline_but_logs_can_be_compared() {
    for (browser, server, expected) in [(30, 0, None), (0, 30, Some("down"))] {
        let db = fixture();
        traffic(&db, DAY - 3600, browser, server);
        traffic(&db, DAY, 0, 10);
        let r = report(&db, DAY, DAY + 86399);
        assert_eq!(r.changes.first().map(|c| c.direction.as_str()), expected);
    }
}

#[test]
fn retained_page_totals_survive_raw_expiry_and_a_busy_log_only_tail() {
    let db = fixture();
    traffic(&db, DAY - 3600, 100, 0);
    traffic(&db, DAY, 20, 0);
    db.execute("DELETE FROM raw_events WHERE ts < ?1", [DAY])
        .unwrap();
    for i in 0..51 {
        db.execute("INSERT INTO stats_hourly(site_id,hour_ts,path,pageviews,server_only_views) VALUES ('x',?1,?2,200,200)",params![DAY-3600,format!("/log-{i}")]).unwrap();
    }
    let r = report(&db, DAY, DAY + 86399);
    assert_eq!(r.changes[0].headline, "/ is down 80%");
}

#[test]
fn different_ai_labels_do_not_make_a_referring_host_new() {
    let db = fixture();
    for hour in [DAY - 3600, DAY] {
        traffic(&db, hour, 12, 0);
    }
    db.execute_batch("INSERT INTO sessions(site_id,visitor_hash,started_ts,last_ts,entry_path,exit_path,referrer_host)
        SELECT site_id,visitor_hash,ts,ts,path,path,'example.org' FROM raw_events;
        UPDATE sessions SET ai_referral='ChatGPT' WHERE id>18;").unwrap();
    let r = report(&db, DAY, DAY + 86399);
    assert_eq!(r.top_referrers.len(), 2);
    assert!(r.changes.is_empty(), "{:?}", r.changes);
    db.execute("DELETE FROM sessions WHERE started_ts < ?1", [DAY])
        .unwrap();
    let r = report(&db, DAY, DAY + 86399);
    assert_eq!(
        r.changes[0].detail,
        "12 visits in this period (none previously)"
    );
}

#[test]
fn calendar_intent_keeps_midnight_even_at_exact_hours() {
    use derecho_core::storage::query::query_calendar_report;
    let db = fixture();
    traffic(&db, DAY, 1, 10);
    for end in [DAY + 35999, DAY + 36000, DAY + 36001] {
        let r = query_calendar_report(&db, "x", DAY, end, 20, &Default::default(), &[]).unwrap();
        assert_eq!((r.overview.from_ts, r.overview.pageviews), (DAY, 1));
        assert!(r.readership.has_browser);
    }
}

#[test]
fn visitor_buckets_count_returning_readers_once_and_mark_missing_history() {
    use derecho_core::storage::query::visitor_series;
    let db = fixture();
    traffic(&db, DAY, 1, 2);
    traffic(&db, DAY + 3600, 1, 2);
    let mut r = report(&db, DAY, DAY + 30 * 86400 - 1);
    let all = ReportFilter::default();
    let s = visitor_series(&db, &r, &all, DAY).unwrap();
    assert_eq!(
        (s.points.len(), s.step_seconds, s.points[0].value, s.partial),
        (120, 21600, 1, false)
    );
    let s = visitor_series(&db, &r, &all, DAY + 1).unwrap();
    assert!(s.partial);
    assert_eq!(s.points[0].hour_ts, DAY + 21600);
    r.overview.to_ts = DAY + 90 * 86400 - 1;
    db.execute_batch("INSERT INTO daily_visitors VALUES ('x',20250101,x'01',1),('x',20250101,x'02',0); DELETE FROM raw_events;").unwrap();
    let cutoff = DAY + 60 * 86400;
    traffic(&db, cutoff, 1, 0);
    // An upgrade extends the policy, but cannot restore pruned raw detail.
    let upgraded = visitor_series(&db, &r, &all, DAY).unwrap();
    assert_eq!(upgraded.points[0].value, 1);
    assert_eq!(upgraded.points[60].value, 1);
    assert!(!upgraded.partial);
    let s = visitor_series(&db, &r, &all, cutoff).unwrap();
    assert_eq!(
        (s.points.len(), s.step_seconds, s.points[0].value, s.partial),
        (90, 86400, 1, false)
    );
    let s = visitor_series(
        &db,
        &r,
        &ReportFilter {
            page: Some("/".into()),
            ..Default::default()
        },
        DAY,
    )
    .unwrap();
    assert_eq!(
        (s.points.len(), s.points[0].hour_ts, s.partial),
        (30, cutoff, true)
    );
}

#[test]
fn quiet_site_retains_real_zeros_despite_older_rollups() {
    let db = fixture();
    traffic(&db, DAY - 40 * 86400, 1, 0);
    db.execute_batch("DELETE FROM raw_events").unwrap();
    let r = report(&db, DAY, DAY + 86400 - 1);
    let s = derecho_core::storage::query::visitor_series(
        &db,
        &r,
        &ReportFilter::default(),
        DAY - 30 * 86400,
    )
    .unwrap();
    assert!(!s.partial);
    assert_eq!(s.points.len(), 24);
    assert!(s.points.iter().all(|point| point.value == 0));
}
