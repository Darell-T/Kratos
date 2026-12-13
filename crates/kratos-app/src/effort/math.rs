use std::sync::LazyLock;

use super::Effort;

const DRIFT: f32 = 2.2;
const WIDEST_GAP: usize = 34;

const POOLS: [&[&str]; 7] = [
    &["dx"],
    &["∂f", "λ", "dx"],
    &["∫f dx", "Av=λv", "∂f"],
    &["∂f/∂x", "∑λ", "[::]", "∫f dx"],
    &["∇·F", "det A", "∫∫f", "[::]", "Av=λv"],
    &["∇×F", "∑∞", "Av=λv", "∫∫f dx", "[::]"],
    &["∇·F", "∫∫f dx", "[::][::]", "∂f/∂x", "Av=λv", "∑∞"],
];

static TAPES: LazyLock<Vec<Vec<u8>>> = LazyLock::new(|| {
    POOLS
        .iter()
        .enumerate()
        .map(|(level, pool)| tape(pool, WIDEST_GAP - 3 * level))
        .collect()
});

fn tier(effort: Effort) -> usize {
    match effort {
        Effort::Low => 0,
        Effort::Medium => 1,
        Effort::High => 2,
        Effort::ExtraHigh => 3,
        Effort::Max => 4,
        Effort::Ultra | Effort::Ultrathink => 5,
        Effort::Ultracode => 6,
    }
}

pub(super) fn etched(effort: Effort, column: usize, row: usize, time: f32) -> bool {
    let tape = &TAPES[tier(effort)];
    let at = (column + (time * DRIFT) as usize) % tape.len();
    row < 8 && tape[at] & (1 << row) != 0
}

fn tape(pool: &[&str], gap: usize) -> Vec<u8> {
    let mut columns = Vec::new();
    for expression in pool {
        for symbol in expression.chars() {
            columns.extend(glyph(symbol).map_or(vec![0], |rows| strokes(&rows)));
            columns.push(0);
        }
        columns.extend(std::iter::repeat_n(0, gap));
    }
    columns
}

fn strokes(rows: &[&str; 5]) -> Vec<u8> {
    (0..rows[0].len())
        .map(|column| {
            rows.iter()
                .enumerate()
                .filter(|(_, line)| line.as_bytes()[column] == b'#')
                .fold(0, |mask, (row, _)| mask | 1 << row)
        })
        .collect()
}

fn glyph(symbol: char) -> Option<[&'static str; 5]> {
    Some(match symbol {
        '∫' => ["..#", ".#.", ".#.", ".#.", "#.."],
        '∂' => [".##.", "...#", ".###", "#..#", ".##."],
        '∑' => ["####", "#...", ".#..", "#...", "####"],
        '∇' => ["#####", "#...#", ".#.#.", ".#.#.", "..#.."],
        'λ' => ["#...", ".#..", ".##.", "#..#", "#..#"],
        '∞' => [".....", ".#.#.", "#.#.#", ".#.#.", "....."],
        '[' => ["##", "#.", "#.", "#.", "##"],
        ']' => ["##", ".#", ".#", ".#", "##"],
        ':' => [".", "#", ".", "#", "."],
        'd' => ["..#", "..#", ".##", "#.#", ".##"],
        'x' => ["...", "#.#", ".#.", "#.#", "..."],
        'f' => [".##", "#..", "###", "#..", "#.."],
        '=' => ["...", "###", "...", "###", "..."],
        'v' => ["...", "#.#", "#.#", ".#.", "..."],
        'A' => [".#.", "#.#", "###", "#.#", "#.#"],
        'F' => ["###", "#..", "##.", "#..", "#.."],
        'e' => [".#.", "#.#", "###", "#..", ".##"],
        't' => [".#.", "###", ".#.", ".#.", ".##"],
        '/' => ["..#", "..#", ".#.", "#..", "#.."],
        '·' => [".", ".", "#", ".", "."],
        '×' => ["...", "#.#", ".#.", "#.#", "..."],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn etched_share(effort: Effort) -> f32 {
        let tape = &TAPES[tier(effort)];
        tape.iter().filter(|&&column| column != 0).count() as f32 / tape.len() as f32
    }

    #[test]
    fn every_symbol_in_the_pools_has_a_glyph_five_rows_tall() {
        for symbol in POOLS
            .iter()
            .flat_map(|pool| pool.iter())
            .flat_map(|text| text.chars())
        {
            if symbol == ' ' {
                continue;
            }
            let rows = glyph(symbol).unwrap_or_else(|| panic!("no glyph for {symbol}"));
            assert!(
                rows.iter().all(|line| line.len() == rows[0].len()),
                "{symbol}"
            );
        }
    }

    #[test]
    fn higher_effort_carries_more_math_through_the_fill() {
        let shares: Vec<f32> = Effort::ALL.into_iter().map(etched_share).collect();
        assert!(
            shares.windows(2).all(|pair| pair[0] <= pair[1]),
            "{shares:?}"
        );
        assert!(shares[0] < 0.2, "Low stays sparse: {}", shares[0]);
    }

    #[test]
    fn the_symbols_drift_along_the_fill_over_time() {
        let cut = |time: f32| -> Vec<bool> {
            (0..60)
                .flat_map(|column| (0..5).map(move |row| (column, row)))
                .map(|(column, row)| etched(Effort::Max, column, row, time))
                .collect()
        };
        assert!(cut(0.).iter().any(|&gone| gone));
        assert_ne!(cut(0.), cut(1.));
        assert_eq!(cut(0.), cut(0.2), "it moves slowly, not every frame");
    }
}
