//! What a model call costs (#524), from the list prices of Anthropic's models. Codex's models
//! have no price here, so their sessions have no cost per turn.

use super::Turn;

/// USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
}

/// By model id, without its date.
const PRICES: &[(&str, Price)] = &[
    ("claude-fable-5-2", price(8.0, 40.0, 0.20)),
    ("claude-fable-5", price(10.0, 50.0, 1.00)),
    ("claude-mythos-5-2", price(8.0, 40.0, 0.20)),
    ("claude-mythos-5", price(10.0, 50.0, 1.00)),
    ("claude-opus-5-5", price(4.0, 20.0, 0.20)),
    ("claude-opus-5", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-5", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-6", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-7", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-8", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-1", price(15.0, 75.0, 1.50)),
    ("claude-opus-4", price(15.0, 75.0, 1.50)),
    ("claude-sonnet-5-5", price(2.0, 10.0, 0.10)),
    ("claude-sonnet-5", price(2.0, 10.0, 0.20)),
    ("claude-sonnet-4-5", price(3.0, 15.0, 0.30)),
    ("claude-sonnet-4-6", price(3.0, 15.0, 0.30)),
    ("claude-sonnet-4", price(3.0, 15.0, 0.30)),
    ("claude-haiku-5-5", price(0.10, 0.50, 0.01)),
    ("claude-haiku-4-5", price(1.0, 5.0, 0.10)),
];

const fn price(input: f64, output: f64, cache_read: f64) -> Price {
    Price {
        input,
        output,
        cache_read,
    }
}

/// The price of a model the table names, exactly or with the date of its release after it:
/// `claude-fable-5-20260101` is `claude-fable-5`. `None` for any other: `claude-opus-5-6` is
/// another model than `claude-opus-5`, and what it costs is not known here.
pub fn of(model: &str) -> Option<Price> {
    PRICES
        .iter()
        .find(|(name, _)| {
            model
                .strip_prefix(name)
                .is_some_and(|rest| rest.is_empty() || is_date(rest))
        })
        .map(|(_, price)| *price)
}

/// `-20260101` or `@20260101`.
fn is_date(rest: &str) -> bool {
    rest.strip_prefix(['-', '@'])
        .is_some_and(|date| date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit()))
}

/// What a turn cost in USD, `None` when its model has no price. A cache write costs 1.25 times
/// the input price for five minutes and twice for an hour.
pub fn turn_cost(turn: &Turn) -> Option<f64> {
    let price = of(turn.model.as_deref()?)?;
    let tokens = turn.input as f64 * price.input
        + turn.cache_read as f64 * price.cache_read
        + turn.cache_write_5m as f64 * price.input * 1.25
        + turn.cache_write_1h as f64 * price.input * 2.0
        + turn.output as f64 * price.output;

    Some(tokens / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_has_the_price_of_its_exact_name_or_its_dated_id() {
        assert_eq!(of("claude-opus-5-5"), Some(price(4.0, 20.0, 0.20)));
        assert_eq!(of("claude-opus-5"), Some(price(5.0, 25.0, 0.50)));
        assert_eq!(of("claude-opus-4-6"), Some(price(5.0, 25.0, 0.50)));
        assert_eq!(of("claude-opus-4-1-20250805"), Some(price(15.0, 75.0, 1.50)));
        assert_eq!(of("claude-sonnet-4-5-20250929"), Some(price(3.0, 15.0, 0.30)));
        assert_eq!(of("claude-fable-5-2"), Some(price(8.0, 40.0, 0.20)));
        assert_eq!(of("claude-fable-5-20260101"), Some(price(10.0, 50.0, 1.00)));
        assert_eq!(of("claude-haiku-5-5"), Some(price(0.10, 0.50, 0.01)));
        assert_eq!(of("claude-haiku-4-5-20251001"), Some(price(1.0, 5.0, 0.10)));
    }

    #[test]
    fn an_unknown_model_has_no_price() {
        assert_eq!(of("gpt-5.5"), None);
        assert_eq!(of("<synthetic>"), None);
        assert_eq!(of("claude-haiku-5"), None);
        assert_eq!(of("claude-opus-50"), None);
        assert_eq!(of("claude-opus-5-6"), None, "not the price of claude-opus-5");
        assert_eq!(of("claude-opus-5-6-20261201"), None);
        assert_eq!(of("claude-fable-5-1"), None);
        assert_eq!(of("claude-opus-5-fast"), None);
    }

    #[test]
    fn a_turn_costs_each_kind_of_token_at_its_price() {
        let turn = Turn {
            model: Some("claude-opus-5-5".into()),
            input: 1_000_000,
            cache_read: 1_000_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: 1_000_000,
            output: 1_000_000,
        };

        // 4 + 0.2 + 4 x 1.25 + 4 x 2 + 20
        assert!((turn_cost(&turn).unwrap() - 37.2).abs() < 1e-9);
        assert_eq!(
            turn_cost(&Turn {
                model: None,
                ..turn.clone()
            }),
            None
        );
        assert_eq!(
            turn_cost(&Turn {
                model: Some("gpt-5.5".into()),
                ..turn
            }),
            None
        );
    }
}
