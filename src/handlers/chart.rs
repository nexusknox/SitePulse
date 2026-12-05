//! Response time chart, drawn as inline SVG on the server.
//!
//! The chart needs no JavaScript library: the handler turns the bucketed
//! history into coordinates and the template writes them into an `<svg>`.
//! Every value placed in the SVG is a number or a label built here, and the
//! template escapes them like any other text.

use crate::models::history::{Bucket, TimeRange, Window};

/// Size of the SVG coordinate system (it scales to the page width).
pub const WIDTH: f64 = 720.0;
pub const HEIGHT: f64 = 240.0;
const LEFT: f64 = 64.0;
const RIGHT: f64 = 16.0;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 40.0;
/// Height of the strip under the plot that marks failed checks.
const FAIL_STRIP: f64 = 8.0;

/// A response time point with its hover text.
pub struct Point {
    pub x: String,
    pub y: String,
    pub title: String,
}

/// A red mark under the plot for a period with failed checks.
pub struct FailureMark {
    pub x: String,
    pub width: String,
    pub title: String,
}

/// An axis label and its position.
pub struct Tick {
    pub pos: String,
    pub label: String,
}

/// Everything the template needs to draw the chart.
pub struct ResponseChart {
    pub view_box: String,
    /// Connected runs of points; a period without successful checks breaks
    /// the line instead of drawing a misleading slope across it.
    pub lines: Vec<String>,
    pub points: Vec<Point>,
    pub failures: Vec<FailureMark>,
    pub y_ticks: Vec<Tick>,
    pub x_ticks: Vec<Tick>,
    /// Left and right plot edges, for the grid lines.
    pub plot_left: String,
    pub plot_right: String,
    pub fail_y: String,
    pub fail_height: String,
    /// Text alternative for screen readers.
    pub summary: String,
    /// Bucket width in words, e.g. "15 minutes".
    pub bucket_label: &'static str,
}

impl ResponseChart {
    pub fn build(buckets: &[Bucket], window: &Window, range: TimeRange) -> ResponseChart {
        let n = range.bucket_count() as f64;
        let plot_w = WIDTH - LEFT - RIGHT;
        let plot_bottom = HEIGHT - BOTTOM - FAIL_STRIP - 4.0;
        let plot_h = plot_bottom - TOP;
        let start = parse_timestamp(&window.start).unwrap_or(0);
        let bucket_secs = range.bucket_seconds();

        let max_ms = buckets
            .iter()
            .filter_map(|b| b.avg_response_ms)
            .fold(0.0_f64, f64::max);
        let y_max = nice_ceiling(max_ms);

        let x_of = |index: i64| LEFT + (index as f64 + 0.5) / n * plot_w;
        let y_of = |ms: f64| plot_bottom - ms / y_max as f64 * plot_h;

        let mut lines = Vec::new();
        let mut points = Vec::new();
        let mut run: Vec<String> = Vec::new();
        let mut previous: Option<i64> = None;
        for bucket in buckets {
            let Some(ms) = bucket.avg_response_ms else {
                continue;
            };
            if previous.is_some_and(|p| p + 1 != bucket.index) && !run.is_empty() {
                lines.push(run.join(" "));
                run.clear();
            }
            let (x, y) = (x_of(bucket.index), y_of(ms));
            run.push(format!("{x:.1},{y:.1}"));
            let successful = bucket.total - bucket.failed;
            points.push(Point {
                x: format!("{x:.1}"),
                y: format!("{y:.1}"),
                title: format!(
                    "{}: average {} ms over {} successful check{}",
                    format_time(start + bucket.index * bucket_secs, range),
                    ms.round() as i64,
                    successful,
                    if successful == 1 { "" } else { "s" },
                ),
            });
            previous = Some(bucket.index);
        }
        if !run.is_empty() {
            lines.push(run.join(" "));
        }

        let slot = plot_w / n;
        let failures = buckets
            .iter()
            .filter(|b| b.failed > 0)
            .map(|b| FailureMark {
                x: format!("{:.1}", LEFT + b.index as f64 * slot),
                width: format!("{:.1}", slot.max(1.5)),
                title: format!(
                    "{}: {} of {} check{} failed",
                    format_time(start + b.index * bucket_secs, range),
                    b.failed,
                    b.total,
                    if b.total == 1 { "" } else { "s" },
                ),
            })
            .collect();

        let y_ticks = [0, y_max / 2, y_max]
            .into_iter()
            .map(|ms| Tick {
                pos: format!("{:.1}", y_of(ms as f64)),
                label: format!("{ms} ms"),
            })
            .collect();

        let span = range.seconds();
        let x_ticks = (0..=4)
            .map(|i| Tick {
                pos: format!("{:.1}", LEFT + plot_w * i as f64 / 4.0),
                label: format_time(start + span * i / 4, range),
            })
            .collect();

        let checks: i64 = buckets.iter().map(|b| b.total).sum();
        let failed: i64 = buckets.iter().map(|b| b.failed).sum();
        let summary = if checks == 0 {
            format!("No checks in the {}.", range.label().to_lowercase())
        } else if points.is_empty() {
            format!(
                "Response time chart for the {}: all {} checks failed, so there are no response times.",
                range.label().to_lowercase(),
                checks,
            )
        } else {
            format!(
                "Response time chart for the {}: {} checks, {} failed, slowest period averaged {} ms.",
                range.label().to_lowercase(),
                checks,
                failed,
                max_ms.round() as i64,
            )
        };

        ResponseChart {
            view_box: format!("0 0 {WIDTH} {HEIGHT}"),
            lines,
            points,
            failures,
            y_ticks,
            x_ticks,
            plot_left: format!("{LEFT:.1}"),
            plot_right: format!("{:.1}", WIDTH - RIGHT),
            fail_y: format!("{:.1}", plot_bottom + 3.0),
            fail_height: format!("{FAIL_STRIP:.1}"),
            summary,
            bucket_label: match range {
                TimeRange::Last24Hours => "15 minutes",
                TimeRange::Last7Days => "2 hours",
                TimeRange::Last30Days => "6 hours",
            },
        }
    }

    /// Bottom edge of the SVG, where the time labels sit.
    pub fn view_box_height(&self) -> String {
        format!("{HEIGHT:.1}")
    }

    /// True when there is at least one point to draw.
    pub fn has_points(&self) -> bool {
        !self.points.is_empty()
    }

    /// True when there is anything to draw: points or failure marks. A
    /// website that only failed still gets a chart showing when it failed.
    pub fn has_data(&self) -> bool {
        self.has_points() || !self.failures.is_empty()
    }
}

/// Rounds `ms` up to 1, 2 or 5 × a power of ten (minimum 10 ms), so the
/// axis labels are round numbers.
fn nice_ceiling(ms: f64) -> i64 {
    let target = ms.ceil().max(10.0) as i64;
    let mut magnitude = 1_i64;
    loop {
        for factor in [1, 2, 5] {
            if factor * magnitude >= target {
                return factor * magnitude;
            }
        }
        magnitude *= 10;
    }
}

/// Seconds since 1970 for a stored timestamp such as
/// `2026-12-04T09:30:12.345Z` (fractions are ignored).
fn parse_timestamp(value: &str) -> Option<i64> {
    let num = |range: std::ops::Range<usize>| value.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

/// Days since 1970-01-01 for a Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The inverse of [`days_from_civil`]: (year, month, day).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A UTC time label: `14:30` for the 24-hour range, `Dec 4` or
/// `Dec 4 18:00` for longer ones.
fn format_time(unix: i64, range: TimeRange) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (_, month, day) = civil_from_days(unix.div_euclid(86_400));
    let secs = unix.rem_euclid(86_400);
    let (hour, minute) = (secs / 3600, secs % 3600 / 60);
    let date = format!("{} {day}", MONTHS[(month - 1) as usize]);
    match range {
        TimeRange::Last24Hours => format!("{hour:02}:{minute:02}"),
        TimeRange::Last7Days => format!("{date} {hour:02}:00"),
        TimeRange::Last30Days => date,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> Window {
        Window {
            start: "2026-12-03T10:00:00.000Z".into(),
            end: "2026-12-04T10:00:00.000Z".into(),
        }
    }

    fn bucket(index: i64, total: i64, failed: i64, avg: Option<f64>) -> Bucket {
        Bucket {
            index,
            total,
            failed,
            avg_response_ms: avg,
        }
    }

    #[test]
    fn timestamps_round_trip() {
        let unix = parse_timestamp("2026-12-04T09:30:12.345Z").unwrap();
        assert_eq!(unix, 1_796_376_612);
        assert_eq!(parse_timestamp("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(parse_timestamp("garbage"), None);
        assert_eq!(civil_from_days(unix / 86_400), (2026, 12, 4));
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(format_time(unix, TimeRange::Last24Hours), "09:30");
        assert_eq!(format_time(unix, TimeRange::Last7Days), "Dec 4 09:00");
        assert_eq!(format_time(unix, TimeRange::Last30Days), "Dec 4");
    }

    #[test]
    fn axis_maximum_is_a_round_number() {
        assert_eq!(nice_ceiling(0.0), 10);
        assert_eq!(nice_ceiling(9.2), 10);
        assert_eq!(nice_ceiling(11.0), 20);
        assert_eq!(nice_ceiling(180.0), 200);
        assert_eq!(nice_ceiling(201.0), 500);
        assert_eq!(nice_ceiling(4_900.0), 5_000);
        assert_eq!(nice_ceiling(5_001.0), 10_000);
    }

    #[test]
    fn gaps_split_the_line_and_failures_are_marked() {
        let buckets = [
            bucket(0, 2, 0, Some(100.0)),
            bucket(1, 1, 0, Some(150.0)),
            // index 2 missing: nothing checked
            bucket(3, 2, 1, Some(90.0)),
            // only failures: no point, but a failure mark
            bucket(4, 1, 1, None),
            bucket(5, 1, 0, Some(80.0)),
        ];
        let chart = ResponseChart::build(&buckets, &window(), TimeRange::Last24Hours);
        assert_eq!(chart.points.len(), 4);
        assert_eq!(chart.lines.len(), 3, "{:?}", chart.lines);
        assert_eq!(chart.lines[0].split(' ').count(), 2);
        assert_eq!(chart.failures.len(), 2);
        assert_eq!(chart.failures[0].title, "10:45: 1 of 2 checks failed");
        assert_eq!(
            chart.points[0].title,
            "10:00: average 100 ms over 2 successful checks"
        );
        // 150 ms peak rounds the axis up to 200 ms.
        let labels: Vec<&str> = chart.y_ticks.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["0 ms", "100 ms", "200 ms"]);
        let x_labels: Vec<&str> = chart.x_ticks.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(x_labels, ["10:00", "16:00", "22:00", "04:00", "10:00"]);
        assert!(chart.has_points());
        assert!(
            chart.summary.contains("7 checks, 2 failed"),
            "{}",
            chart.summary
        );
    }

    #[test]
    fn higher_response_times_are_drawn_higher() {
        let buckets = [bucket(0, 1, 0, Some(10.0)), bucket(1, 1, 0, Some(1000.0))];
        let chart = ResponseChart::build(&buckets, &window(), TimeRange::Last24Hours);
        let y = |i: usize| chart.points[i].y.parse::<f64>().unwrap();
        // SVG y grows downwards.
        assert!(y(1) < y(0));
        assert_eq!(chart.points[1].y, format!("{TOP:.1}"));
    }

    #[test]
    fn empty_history_has_no_points() {
        let chart = ResponseChart::build(&[], &window(), TimeRange::Last7Days);
        assert!(!chart.has_data());
        assert!(chart.lines.is_empty());
        assert_eq!(chart.summary, "No checks in the last 7 days.");
    }

    #[test]
    fn failures_alone_still_produce_a_chart() {
        let buckets = [bucket(2, 3, 3, None)];
        let chart = ResponseChart::build(&buckets, &window(), TimeRange::Last24Hours);
        assert!(!chart.has_points());
        assert!(chart.has_data());
        assert_eq!(chart.failures.len(), 1);
        assert!(
            chart.summary.contains("all 3 checks failed"),
            "{}",
            chart.summary
        );
    }
}
