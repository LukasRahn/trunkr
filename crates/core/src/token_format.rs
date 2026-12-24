//! A token count as the app shows it (Electron's `shared/token-format.ts`): small ones exact,
//! large ones abbreviated. One implementation for every place that shows such a number and must
//! read the same: the Discord status line and a pane's context readout.

use crate::js::js_to_fixed;

/// A token count as the app writes it (Electron's `formatTokens`): exact below 1000, else to one
/// decimal with K, M or B.
pub fn format_tokens(n: f64) -> String {
    if n < 1000.0 {
        format!("{n}")
    } else if n < 1_000_000.0 {
        format!("{}K", js_to_fixed(n / 1000.0, 1))
    } else if n < 1_000_000_000.0 {
        format!("{}M", js_to_fixed(n / 1_000_000.0, 1))
    } else {
        format!("{}B", js_to_fixed(n / 1_000_000_000.0, 1))
    }
}

/// A whole count with a comma between each three digits, `n.toLocaleString('en-US')`.
pub fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_written_as_electrons_format_tokens_writes_them() {
        // Electron 43's own answers, ties included (`toFixed` takes the larger of two tenths).
        let electron = [
            (1_u64, "1"),
            (999, "999"),
            (1000, "1.0K"),
            (1049, "1.0K"),
            (1050, "1.1K"),
            (1150, "1.1K"),
            (1250, "1.3K"),
            (1750, "1.8K"),
            (2250, "2.3K"),
            (2350, "2.4K"),
            (9950, "9.9K"),
            (99950, "100.0K"),
            (999949, "999.9K"),
            (999950, "1000.0K"),
            (999999, "1000.0K"),
            (1000000, "1.0M"),
            (1250000, "1.3M"),
            (2250000, "2.3M"),
            (1050000, "1.1M"),
            (999950000, "1000.0M"),
            (999999999, "1000.0M"),
            (1000000000, "1.0B"),
            (1250000000, "1.3B"),
            (2250000000, "2.3B"),
            (1234567890123, "1234.6B"),
            (9007199254740991, "9007199.3B"),
        ];
        for (n, text) in electron {
            assert_eq!(format_tokens(n as f64), text, "{n}");
        }
    }

    #[test]
    fn whole_counts_are_grouped_as_en_us_groups_them() {
        let electron = [
            (0_u64, "0"),
            (7, "7"),
            (999, "999"),
            (1000, "1,000"),
            (37_105, "37,105"),
            (232_300, "232,300"),
            (1_000_000, "1,000,000"),
            (1_200_000, "1,200,000"),
            (u64::MAX, "18,446,744,073,709,551,615"),
        ];
        for (n, text) in electron {
            assert_eq!(group_thousands(n), text, "{n}");
        }
    }
}
