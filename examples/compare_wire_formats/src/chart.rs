//! The book's wire-size chart: one bar per format, its size relative to the smallest encoding of each message,
//! grouped by how the format evolves.

use crate::rows::{Evolution, Message};
use book_outputs::svg::Svg;

const WIDTH: f64 = 720.0;
/// Left edge of the bars; the format names sit before it.
const BAR_X: f64 = 220.0;
/// Longest bar, for the largest ratio.
const BAR_WIDTH_MAX: f64 = 410.0;
const ROW_HEIGHT: f64 = 22.0;
const BAR_HEIGHT: f64 = 14.0;
const GROUP_HEAD: f64 = 30.0;
const TOP: f64 = 56.0;
const BOTTOM: f64 = 44.0;

/// The four groups in chart order, each with its colour class of the figure stylesheet and heading.
const GROUPS: [(Evolution, &str, &str); 4] = [
    (
        Evolution::SchemaRules,
        "blue",
        "Schema rules: a later revision adds fields",
    ),
    (
        Evolution::SelfDescribing,
        "amber",
        "Self-describing: names travel with the data",
    ),
    (
        Evolution::ExtensionMarkers,
        "green",
        "Extension markers: room reserved for later fields",
    ),
    (
        Evolution::None,
        "purple",
        "None: any change breaks old readers",
    ),
];

/// One format's mean size over the messages, as a multiple of each message's smallest encoding.
struct Bar {
    format: &'static str,
    evolution: Evolution,
    /// Thousandths of the smallest encoding, so the text rounds the same on every machine
    ratio_milli: u64,
}

fn bars(messages: &[Message]) -> Vec<Bar> {
    let first = &messages[0];
    (0..first.rows.len())
        .map(|i| {
            let sum_milli: u64 = messages
                .iter()
                .map(|message| {
                    let smallest = message
                        .rows
                        .iter()
                        .map(|row| row.bytes.len())
                        .min()
                        .expect("every message has rows") as u64;
                    message.rows[i].bytes.len() as u64 * 1000 / smallest
                })
                .sum();
            Bar {
                format: first.rows[i].format,
                evolution: first.rows[i].evolution,
                ratio_milli: sum_milli / messages.len() as u64,
            }
        })
        .collect()
}

/// A ratio in thousandths, rounded half up to hundredths.
fn hundredths(milli: u64) -> u64 {
    (milli + 5) / 10
}

/// The chart as an SVG figure, drawn in the classes of the figure stylesheet.
pub fn svg(messages: &[Message]) -> String {
    let bars = bars(messages);
    let max_milli = bars
        .iter()
        .map(|bar| bar.ratio_milli)
        .max()
        .expect("there are formats");
    let height = TOP + GROUPS.len() as f64 * GROUP_HEAD + bars.len() as f64 * ROW_HEIGHT + BOTTOM;
    // the bar of a ratio, in whole units so the file is the same on every machine
    let scale = |milli: u64| (milli * BAR_WIDTH_MAX as u64 / max_milli) as f64;
    let mut svg = Svg::new(
        WIDTH,
        height,
        &format!(
            "Wire size of each format relative to the smallest encoding: for each of {} formats, the mean over {} \
             messages of its size divided by the smallest encoding of that message; 1.00 means always the \
             smallest. The bars are grouped by how the format lets a later revision add a field.",
            bars.len(),
            messages.len()
        ),
    );
    svg.text(
        (20.0, 30.0),
        "start",
        "strong",
        &format!(
            "Size relative to the smallest encoding, mean over {} messages",
            messages.len()
        ),
    );
    let one_x = BAR_X + scale(1000);
    let mut y = TOP;
    for (evolution, class, heading) in GROUPS {
        let mut group: Vec<&Bar> = bars
            .iter()
            .filter(|bar| bar.evolution.as_str() == evolution.as_str())
            .collect();
        group.sort_by_key(|bar| bar.ratio_milli);
        svg.rect((20.0, y + 10.0), (12.0, 12.0), 2.0, class);
        svg.text((40.0, y + 21.0), "start", "strong", heading);
        y += GROUP_HEAD;
        let rows_bottom = y + group.len() as f64 * ROW_HEIGHT - (ROW_HEIGHT - BAR_HEIGHT);
        svg.line((BAR_X, y - 4.0), (BAR_X, rows_bottom + 4.0), "thin");
        svg.line((one_x, y - 4.0), (one_x, rows_bottom + 4.0), "thin dash");
        for bar in group {
            let width = scale(bar.ratio_milli).max(2.0);
            let text_y = y + BAR_HEIGHT - 2.0;
            svg.text((BAR_X - 10.0, text_y), "end", "", bar.format);
            svg.rect((BAR_X, y), (width, BAR_HEIGHT), 3.0, class);
            svg.text(
                (BAR_X + width + 6.0, text_y),
                "start",
                "",
                &format!(
                    "{}.{:02}",
                    hundredths(bar.ratio_milli) / 100,
                    hundredths(bar.ratio_milli) % 100
                ),
            );
            y += ROW_HEIGHT;
        }
    }
    svg.text((one_x, y + 20.0), "middle", "soft", "1.00: the smallest");
    svg.finish()
}
