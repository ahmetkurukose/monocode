//! Antigravity's quota, as `agy usage` prints it: one row per model with the
//! share of its quota that is left and when it resets.
use super::{FetchError, Snapshot, Window};
use crate::provider::Kind;

struct Row {
    remaining: f64,
    resets_at: Option<i64>,
}

/// `group<TAB>model<TAB>N%<TAB>RFC 3339 reset`, plain or inside the JSON
/// envelope's `response`.
fn rows(output: &str) -> Vec<Row> {
    let text = serde_json::from_str::<serde_json::Value>(output.trim())
        .ok()
        .and_then(|value| value["response"].as_str().map(str::to_owned))
        .unwrap_or_else(|| output.to_owned());
    text.lines()
        .filter_map(|line| {
            let mut cells = line.split('\t').skip(2);
            let remaining = cells.next()?.trim().strip_suffix('%')?.parse().ok()?;
            let resets_at = cells
                .next()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at.trim()).ok())
                .map(|at| at.timestamp_millis())
                // An unset reset is printed as the epoch.
                .filter(|at| *at > 0);
            Some(Row {
                remaining,
                resets_at,
            })
        })
        .collect()
}

fn snapshot(output: &str, now: i64) -> Result<Snapshot, FetchError> {
    let rows = rows(output);
    // The model with the least quota left is the one that stops a turn.
    let Some(tightest) = rows
        .iter()
        .min_by(|a, b| a.remaining.total_cmp(&b.remaining))
    else {
        return Err(FetchError::failed("Antigravity reported no usage."));
    };
    if tightest.remaining >= 100. && rows.iter().all(|row| row.resets_at.is_none()) {
        return Err(FetchError {
            message: "Antigravity reports every model at 100% of its quota, with no reset time."
                .into(),
            unavailable: true,
            label: Some("full quota"),
        });
    }
    Ok(Snapshot {
        windows: vec![Window {
            used_percent: (100. - tightest.remaining).clamp(0., 100.),
            minutes: 1_440,
            resets_at: tightest.resets_at,
        }],
        updated_at: now,
        ..Default::default()
    })
}

pub(super) fn fetch() -> Result<Snapshot, FetchError> {
    let output =
        crate::accounts::login::cli_output(Kind::Antigravity, &["usage"], &Default::default())
            .map_err(|message| FetchError {
                message,
                unavailable: true,
                label: Some("usage unavailable"),
            })?;
    snapshot(&output, super::now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_tightest_model_is_the_window_and_a_full_quota_says_so() {
        let full = "All Models\tGemini 4 Carbon (Medium)\t100%\t1970-01-01T00:00:00Z\n\
                    All Models\tGemini 4 Neon (High)\t100%\t1970-01-01T00:00:00Z\n";
        let error = snapshot(full, 0).unwrap_err();
        assert_eq!(error.label, Some("full quota"));
        let metered = serde_json::json!({"status":"SUCCESS","response":
            "All Models\tGemini 4 Carbon (Medium)\t100%\t1970-01-01T00:00:00Z\n\
             All Models\tGemini 4 Neon (High)\t35%\t2026-12-05T00:00:00Z\n"})
        .to_string();
        let usage = snapshot(&metered, 7).unwrap();
        assert_eq!(usage.windows[0].used_percent, 65.);
        assert_eq!(usage.windows[0].resets_at, Some(1_796_428_800_000));
        assert!(snapshot("Not signed in", 0).unwrap_err().label.is_none());
    }
}
