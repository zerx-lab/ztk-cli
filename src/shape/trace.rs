//! Port of the encoders in `tools/details/spotlight.ts`.

/// Lines a trace covers.
pub const VIEW_LINES: usize = 5_000;

/// The highest value two base-36 digits hold.
const RANK_LEVELS: f64 = 1295.0;

/// Two base-36 digits per value, relative to `max`.
pub fn encode_rank_part(values: &[f64], max: f64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let values = &values[..values.len().min(VIEW_LINES)];
    let mut out = String::with_capacity(2 * values.len());
    for value in values {
        let level = if max > 0.0 { ((value / max).clamp(0.0, 1.0) * RANK_LEVELS + 0.5).floor() as usize } else { 0 };
        out.push(char::from(DIGITS[level / 36]));
        out.push(char::from(DIGITS[level % 36]));
    }
    out
}

/// 0 (coldest) to 9 (hottest) among the scored lines. Ties share their mean place; a lone scored line is 9.
pub fn heat_ranks(scores: &[Option<f64>]) -> Vec<Option<u8>> {
    let mut order: Vec<(f64, usize)> =
        scores.iter().enumerate().filter_map(|(line, score)| Some(((*score)?, line))).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut ranks = vec![None; scores.len()];
    let mut i = 0;
    while i < order.len() {
        let mut j = i;
        while j + 1 < order.len() && order[j + 1].0 == order[i].0 {
            j += 1;
        }
        let rank = if order.len() > 1 { (i + j) as f64 / 2.0 / (order.len() - 1) as f64 } else { 1.0 };
        let digit = (rank * 9.0 + 0.5).floor() as u8;
        for &(_, line) in &order[i..=j] {
            ranks[line] = Some(digit);
        }
        i = j + 1;
    }
    ranks
}

/// One character per line: its heat rank, or `-`. Only the first `max_lines` count; trailing `-` are left out.
pub fn encode_heat(scores: &[Option<f64>], max_lines: usize) -> String {
    let ranks = heat_ranks(&scores[..scores.len().min(max_lines)]);
    let shown = ranks.iter().rposition(Option::is_some).map_or(0, |last| last + 1);
    ranks[..shown].iter().map(|rank| rank.map_or('-', |digit| char::from(b'0' + digit))).collect()
}

/// 1-based inclusive runs of kept lines.
pub fn kept_ranges(kept: &[bool]) -> Vec<[usize; 2]> {
    let mut out: Vec<[usize; 2]> = Vec::new();
    for (i, _) in kept.iter().enumerate().filter(|(_, kept)| **kept) {
        match out.last_mut() {
            Some(run) if run[1] == i => run[1] = i + 1,
            _ => out.push([i + 1, i + 1]),
        }
    }
    out
}
