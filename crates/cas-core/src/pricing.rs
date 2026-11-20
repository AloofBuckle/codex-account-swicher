//! Offline, exact-model-id Codex text-token reference estimates.
//!
//! The subscription estimate uses the included-allowance speed multiplier
//! against reference USD token rates, not purchased credits or an actual bill.
//! An API rate requires positive request-level API-key evidence. For speed we
//! can observe the requested tier, not backend routing. API cache writes use
//! the documented 30-minute rate because rollouts do not record retention.

use crate::usage::{PricingMode, TokenCounts, UsageRecord, UsageReport};
use chrono::DateTime;
use serde::Serialize;
use std::collections::BTreeMap;

mod catalog;
pub use catalog::rate_for_model_in_mode;
use catalog::{API_FAST, API_SPEED, CODEX_SPEED};

pub const PRICING_AS_OF: &str = "2026-11-20";
const PICO_USD_PER_USD: u128 = 1_000_000_000_000;
const BASIS: u128 = 10_000;

/// Basis-point multipliers for the four mutually exclusive token classes.
#[derive(Debug, Clone, Copy)]
pub struct TokenMultipliers {
    pub input: u32,
    pub cached_input: u32,
    pub cache_write: u32,
    pub output: u32,
}
impl TokenMultipliers {
    const STANDARD: Self = Self {
        input: 10_000,
        cached_input: 10_000,
        cache_write: 10_000,
        output: 10_000,
    };
}

#[derive(Debug, Clone, Copy)]
pub struct LongContextRate {
    /// The premium starts strictly above this many request input tokens.
    pub above_input_tokens: u64,
    /// Once triggered, these factors apply to the entire request.
    pub multipliers: TokenMultipliers,
}

#[derive(Debug, Clone, Copy)]
pub struct TierRate {
    pub multiplier_bps: u32,
    /// For a tier that is only documented below a prompt size, inclusive.
    pub max_input_tokens: Option<u64>,
    /// (UTC Unix second at which the promotional rate ends, subsequent bps).
    pub scheduled_change: Option<(i64, u32)>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ServiceTierRates {
    pub fast: Option<TierRate>,
    pub ultrafast: Option<TierRate>,
    pub flex: Option<TierRate>,
    pub batch: Option<TierRate>,
}

/// One exact model's rates for one authentication mode. All rates are integer
/// micro-USD per 1M tokens; a token times its rate yields pico-USD.
#[derive(Debug, Clone, Copy)]
pub struct ModelRate {
    pub canonical_id: &'static str,
    pub input_micro_usd_per_mtok: u64,
    pub cached_micro_usd_per_mtok: u64,
    pub cache_write_micro_usd_per_mtok: u64,
    pub output_micro_usd_per_mtok: u64,
    pub long_context: Option<LongContextRate>,
    pub service_tiers: ServiceTierRates,
    pub source_url: &'static str,
}

pub fn rate_for_model(model_id: &str) -> Option<ModelRate> {
    rate_for_model_in_mode(model_id, PricingMode::Subscription)
}

fn rate_for_record(record: &UsageRecord) -> Option<ModelRate> {
    rate_for_model_in_mode(&record.model, record.pricing_mode)
}

#[derive(Debug, Clone, Serialize)]
pub struct ResponsePrice {
    /// Canonical ID of the exact-match pricing entry used, not a family prefix.
    pub price_model_id: String,
    pub price_source_url: String,
    pub price_as_of: String,
    pub long_context_surcharge: bool,
    pub standard_usd: String,
    /// Tier-adjusted reference; null when an explicit tier cannot be priced.
    pub estimated_usd: Option<String>,
    /// Normalized tier used for the estimate, if one can be priced.
    pub priced_service_tier: Option<String>,
    /// requested, assumed_standard, or unpriced_requested.
    pub service_tier_basis: String,
    pub service_tier_source_url: Option<String>,
    /// Already included in standard_usd. This is just the *extra* 25% over
    /// the regular input price charged for reported cache-write tokens.
    pub cache_write_premium_usd: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelPriceSummary {
    pub model: String,
    pub responses: usize,
    pub standard_usd: String,
    pub estimated_usd: String,
    pub cache_write_premium_usd: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnpricedGroup {
    pub model: String,
    pub reason: String,
    pub responses: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct PricingSummary {
    pub as_of: String,
    pub currency: String,
    pub unit: String,
    pub priced_responses: usize,
    pub unpriced_responses: usize,
    pub long_context_responses: usize,
    /// Standard cost was known, but a requested tier could not be estimated.
    pub tier_unpriced_responses: usize,
    /// Total only over priced responses (not the entire archive if unpriced > 0).
    pub standard_usd: String,
    pub estimated_usd: String,
    pub cache_write_premium_usd: String,
    pub models: Vec<ModelPriceSummary>,
    /// Pricing mode totals, including unpriced usage in the Token counters.
    pub modes: Vec<PricingModeSummary>,
    pub unpriced: Vec<UnpricedGroup>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PricingModeSummary {
    pub mode: PricingMode,
    pub responses: usize,
    pub priced_responses: usize,
    pub unpriced_responses: usize,
    pub tokens: TokenCounts,
    pub standard_usd: String,
    pub estimated_usd: String,
    pub cache_write_premium_usd: String,
    pub models: Vec<ModelPriceSummary>,
}

impl Default for PricingSummary {
    fn default() -> Self {
        Self {
            as_of: PRICING_AS_OF.to_owned(),
            currency: "USD".to_owned(),
            unit: "Codex included-allowance equivalent/API-key requested-tier text-token reference estimate"
                .to_owned(),
            priced_responses: 0,
            unpriced_responses: 0,
            long_context_responses: 0,
            tier_unpriced_responses: 0,
            standard_usd: "0".to_owned(),
            estimated_usd: "0".to_owned(),
            cache_write_premium_usd: "0".to_owned(),
            models: Vec::new(),
            modes: Vec::new(),
            unpriced: Vec::new(),
        }
    }
}

#[derive(Default)]
struct Accumulator {
    count: usize,
    standard: u128,
    estimated: u128,
    cache_write_premium: u128,
}

#[derive(Default)]
struct ModeAccumulator {
    responses: usize,
    tokens: TokenCounts,
    priced: Accumulator,
    models: BTreeMap<String, Accumulator>,
}

/// One pico-USD is exactly 1e-12 dollars; rates expressed as micro-USD/Mtok
/// multiply directly by a token count to yield pico-USD.
fn usd_from_pico(pico: u128) -> String {
    let dollars = pico / PICO_USD_PER_USD;
    let decimals = format!("{:012}", pico % PICO_USD_PER_USD);
    let decimals = decimals.trim_end_matches('0');
    if decimals.is_empty() {
        dollars.to_string()
    } else {
        format!("{dollars}.{decimals}")
    }
}

fn standard_scaled(record: &UsageRecord, rate: &ModelRate) -> Option<(u128, bool)> {
    let TokenCounts {
        input_tokens,
        cached_input_tokens,
        cache_write_input_tokens,
        output_tokens,
        ..
    } = &record.tokens;
    let fresh = input_tokens
        .checked_sub(*cached_input_tokens)?
        .checked_sub(*cache_write_input_tokens)?;
    // GPT-5.6+ reports the write counter explicitly, even if it is zero.
    // Earlier JSONL versions may omit it. A missing value is NOT proof of
    // zero cache writes, so do not quote a lower-priced guess.
    if rate.cache_write_micro_usd_per_mtok != rate.input_micro_usd_per_mtok
        && !record.cache_write_count_reported
    {
        return None;
    }
    if rate.long_context.is_some() && record.request_context_tokens.is_none() {
        // Delta-derived legacy tokens are not proof of the size of one prompt.
        // Do not silently omit a potentially expensive long-context premium.
        return None;
    }
    let context = rate.long_context.filter(|rule| {
        record
            .request_context_tokens
            .is_some_and(|n| n > rule.above_input_tokens)
    });
    let mult = context.map_or(TokenMultipliers::STANDARD, |rule| rule.multipliers);
    let scaled = [
        (fresh, rate.input_micro_usd_per_mtok, mult.input),
        (
            *cached_input_tokens,
            rate.cached_micro_usd_per_mtok,
            mult.cached_input,
        ),
        (
            *cache_write_input_tokens,
            rate.cache_write_micro_usd_per_mtok,
            mult.cache_write,
        ),
        (*output_tokens, rate.output_micro_usd_per_mtok, mult.output),
    ]
    .into_iter()
    .map(|(count, unit, bps)| u128::from(count) * u128::from(unit) * u128::from(bps))
    .sum();
    // Return an unrounded subtotal in pico-USD times BASIS so tier and
    // context can compose before the final rounding.
    Some((scaled, context.is_some()))
}

fn round_pico(value: u128, divisor: u128) -> u128 {
    (value + divisor / 2) / divisor
}

#[cfg(test)]
fn standard_pico(record: &UsageRecord, rate: &ModelRate) -> Option<(u128, bool)> {
    standard_scaled(record, rate).map(|(cost, long)| (round_pico(cost, BASIS), long))
}

/// Portion already included in the Standard baseline, not an additional charge.
fn cache_write_premium_pico(record: &UsageRecord, rate: &ModelRate, long: bool) -> u128 {
    let uplift = rate
        .cache_write_micro_usd_per_mtok
        .saturating_sub(rate.input_micro_usd_per_mtok);
    let bps = rate
        .long_context
        .filter(|_| long)
        .map_or(10_000, |rule| rule.multipliers.cache_write);
    round_pico(
        u128::from(record.tokens.cache_write_input_tokens) * u128::from(uplift) * u128::from(bps),
        BASIS,
    )
}

struct TierEstimate {
    tier: &'static str,
    basis: &'static str,
    multiplier_bps: u32,
}

fn service_tier_estimate(record: &UsageRecord, rate: &ModelRate) -> Option<TierEstimate> {
    let requested = record.requested_service_tier.as_deref();
    let (tier, rule) = match requested {
        None | Some("" | "auto") => {
            return Some(TierEstimate {
                tier: "standard",
                basis: "assumed_standard",
                multiplier_bps: 10_000,
            });
        }
        Some("default" | "standard") => {
            return Some(TierEstimate {
                tier: "standard",
                basis: "requested",
                multiplier_bps: 10_000,
            });
        }
        Some("fast" | "priority") => ("fast", rate.service_tiers.fast?),
        Some("ultrafast") => ("ultrafast", rate.service_tiers.ultrafast?),
        Some("flex") => ("flex", rate.service_tiers.flex?),
        Some("batch") => ("batch", rate.service_tiers.batch?),
        _ => return None,
    };
    if let Some(max) = rule.max_input_tokens
        && record.request_context_tokens.is_none_or(|n| n > max)
    {
        return None;
    }
    let mut multiplier_bps = rule.multiplier_bps;
    if let Some((until, after)) = rule.scheduled_change {
        // Do not guess a promotional rate for undated records.
        let time = DateTime::parse_from_rfc3339(record.timestamp.as_deref()?)
            .ok()?
            .timestamp();
        if time >= until {
            multiplier_bps = after;
        }
    }
    Some(TierEstimate {
        tier,
        basis: "requested",
        multiplier_bps,
    })
}

pub(crate) fn fill_report_prices(report: &mut UsageReport) {
    let mut total = Accumulator::default();
    let mut long_context_responses = 0;
    let mut tier_unpriced_responses = 0;
    let mut unpriced: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut by_model: BTreeMap<String, Accumulator> = BTreeMap::new();
    let mut by_mode: BTreeMap<PricingMode, ModeAccumulator> = BTreeMap::new();
    // Always show both categories in --detailed, including an empty API
    // group, so the user can see how much of the history was classified.
    by_mode.entry(PricingMode::Subscription).or_default();
    by_mode.entry(PricingMode::ApiKey).or_default();

    for session in &mut report.sessions {
        for record in &mut session.records {
            let mode = by_mode.entry(record.pricing_mode).or_default();
            mode.responses += 1;
            mode.tokens.add_assign(&record.tokens);
            let Some(rate) = rate_for_record(record) else {
                *unpriced
                    .entry((record.model.clone(), "unknown_exact_model_id".into()))
                    .or_default() += 1;
                continue;
            };
            let Some((scaled, long)) = standard_scaled(record, &rate) else {
                let reason = if record
                    .tokens
                    .input_tokens
                    .checked_sub(record.tokens.cached_input_tokens)
                    .and_then(|rest| rest.checked_sub(record.tokens.cache_write_input_tokens))
                    .is_none()
                {
                    "invalid_cache_breakdown"
                } else if rate.cache_write_micro_usd_per_mtok != rate.input_micro_usd_per_mtok
                    && !record.cache_write_count_reported
                {
                    "missing_cache_write_counter"
                } else {
                    "missing_per_request_input_for_long_context"
                };
                *unpriced
                    .entry((record.model.clone(), reason.to_owned()))
                    .or_default() += 1;
                continue;
            };
            let standard = round_pico(scaled, BASIS);
            let tier = service_tier_estimate(record, &rate);
            let estimated = tier
                .as_ref()
                .map(|r| round_pico(scaled * u128::from(r.multiplier_bps), BASIS * BASIS));
            tier_unpriced_responses += usize::from(estimated.is_none());
            let write_premium = cache_write_premium_pico(record, &rate, long);
            record.price = Some(ResponsePrice {
                price_model_id: rate.canonical_id.to_owned(),
                price_source_url: rate.source_url.to_owned(),
                price_as_of: PRICING_AS_OF.to_owned(),
                long_context_surcharge: long,
                standard_usd: usd_from_pico(standard),
                estimated_usd: estimated.map(usd_from_pico),
                priced_service_tier: tier.as_ref().map(|r| r.tier.to_owned()),
                service_tier_basis: tier
                    .as_ref()
                    .map_or("unpriced_requested", |r| r.basis)
                    .to_owned(),
                service_tier_source_url: tier.as_ref().filter(|r| r.tier != "standard").map(|r| {
                    match record.pricing_mode {
                        PricingMode::Subscription => CODEX_SPEED,
                        PricingMode::ApiKey if r.tier == "fast" => API_FAST,
                        PricingMode::ApiKey => API_SPEED,
                    }
                    .to_owned()
                }),
                cache_write_premium_usd: usd_from_pico(write_premium),
            });
            total.count += 1;
            total.standard += standard;
            total.estimated += estimated.unwrap_or(0);
            total.cache_write_premium += write_premium;
            mode.priced.count += 1;
            mode.priced.standard += standard;
            mode.priced.estimated += estimated.unwrap_or(0);
            mode.priced.cache_write_premium += write_premium;
            let mode_model = mode.models.entry(record.model.clone()).or_default();
            mode_model.count += 1;
            mode_model.standard += standard;
            mode_model.estimated += estimated.unwrap_or(0);
            mode_model.cache_write_premium += write_premium;
            long_context_responses += usize::from(long);
            let model = by_model.entry(record.model.clone()).or_default();
            model.count += 1;
            model.standard += standard;
            model.estimated += estimated.unwrap_or(0);
            model.cache_write_premium += write_premium;
        }
    }

    report.pricing = PricingSummary {
        as_of: PRICING_AS_OF.to_owned(),
        currency: "USD".to_owned(),
        unit: "Codex included-allowance equivalent/API-key requested-tier text-token reference estimate"
            .to_owned(),
        priced_responses: total.count,
        unpriced_responses: unpriced.values().sum(),
        long_context_responses,
        tier_unpriced_responses,
        standard_usd: usd_from_pico(total.standard),
        estimated_usd: usd_from_pico(total.estimated),
        cache_write_premium_usd: usd_from_pico(total.cache_write_premium),
        models: by_model
            .into_iter()
            .map(|(model, v)| ModelPriceSummary {
                model,
                responses: v.count,
                standard_usd: usd_from_pico(v.standard),
                estimated_usd: usd_from_pico(v.estimated),
                cache_write_premium_usd: usd_from_pico(v.cache_write_premium),
            })
            .collect(),
        modes: by_mode
            .into_iter()
            .map(|(mode, v)| PricingModeSummary {
                mode,
                responses: v.responses,
                priced_responses: v.priced.count,
                unpriced_responses: v.responses - v.priced.count,
                tokens: v.tokens,
                standard_usd: usd_from_pico(v.priced.standard),
                estimated_usd: usd_from_pico(v.priced.estimated),
                cache_write_premium_usd: usd_from_pico(v.priced.cache_write_premium),
                models: v
                    .models
                    .into_iter()
                    .map(|(model, p)| ModelPriceSummary {
                        model,
                        responses: p.count,
                        standard_usd: usd_from_pico(p.standard),
                        estimated_usd: usd_from_pico(p.estimated),
                        cache_write_premium_usd: usd_from_pico(p.cache_write_premium),
                    })
                    .collect(),
            })
            .collect(),
        unpriced: unpriced
            .into_iter()
            .map(|((model, reason), responses)| UnpricedGroup {
                model,
                reason,
                responses,
            })
            .collect(),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::UsageSource;

    fn sample(model: &str, input: u64, cached: u64, writes: u64, output: u64) -> UsageRecord {
        UsageRecord {
            source: UsageSource::TokenUsageRecord,
            model: model.into(),
            pricing_mode: PricingMode::Subscription,
            requested_service_tier: Some("default".into()),
            timestamp: None,
            response_id: None,
            turn_id: None,
            tokens: TokenCounts {
                input_tokens: input,
                cached_input_tokens: cached,
                cache_write_input_tokens: writes,
                output_tokens: output,
                reasoning_output_tokens: 0,
            },
            cache_write_count_reported: true,
            tool_calls: 0,
            tool_call_ids: Vec::new(),
            request_context_tokens: Some(input),
            model_context_window: None,
            price: None,
            dedup_id: String::new(),
        }
    }

    #[test]
    fn exact_ids_are_the_only_matches() {
        for id in [
            "gpt-5.2",
            "gpt-5.2-codex",
            "gpt-5.2-pro",
            "gpt-5.3-codex",
            "gpt-5.3-chat-latest",
            "gpt-5.4",
            "gpt-5.4-mini",
            "gpt-5.4-nano",
            "gpt-5.4-pro",
            "gpt-5.5",
            "gpt-5.5-pro",
            "gpt-5.6",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
            "gpt-5.6-cyber",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-6.1-sol",
            "gpt-6.1-terra",
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-5.4-mini-2026-03-17",
            "gpt-5.5-2026-04-23",
        ] {
            assert!(rate_for_model(id).is_some(), "missing {id}");
        }
        for id in [
            "gpt-5.1",
            "gpt-5.3",
            "gpt-5.3-codex-spark",
            "gpt-6.1",
            "gpt-6.1-astra",
            "gpt-6-astra-2027-01-01",
            "gpt-5.4-mini-preview",
            "GPT-6-SOL",
            "gpt-6-sol ",
            "unknown",
        ] {
            assert!(rate_for_model(id).is_none(), "must not match {id}");
        }
        assert_eq!(
            rate_for_model("gpt-5.6").unwrap().canonical_id,
            "gpt-5.6-sol"
        );
    }

    #[test]
    fn cached_tokens_and_cache_writes_are_not_double_counted() {
        let rec = sample("gpt-6.1-sol", 1_000_000, 600_000, 100_000, 200_000);
        let (pico, long) = standard_pico(&rec, &rate_for_model(&rec.model).unwrap()).unwrap();
        // 300k fresh * $2 + 600k cached * $0.10 + 100k write * $2
        // => $0.86 input; $2 output; included-subscription Sol has no premium.
        assert!(!long);
        assert_eq!(usd_from_pico(pico), "2.86");
        assert_eq!(
            usd_from_pico(cache_write_premium_pico(
                &rec,
                &rate_for_model(&rec.model).unwrap(),
                long,
            )),
            "0"
        );
    }

    #[test]
    fn explicit_api_key_uses_api_cache_write_and_long_context_pricing() {
        let mut rec = sample("gpt-6.1-sol", 1_000_000, 600_000, 100_000, 200_000);
        let (subscription, sub_long) =
            standard_pico(&rec, &rate_for_record(&rec).unwrap()).unwrap();
        assert!(!sub_long);
        assert_eq!(usd_from_pico(subscription), "2.86");

        rec.pricing_mode = PricingMode::ApiKey;
        let rate = rate_for_record(&rec).unwrap();
        assert!(rate.long_context.is_some());
        assert_eq!(rate.cache_write_micro_usd_per_mtok, 2_500_000);
        let (api, api_long) = standard_pico(&rec, &rate).unwrap();
        assert!(api_long);
        assert_eq!(usd_from_pico(api), "4.82");
        assert_eq!(
            usd_from_pico(cache_write_premium_pico(&rec, &rate, api_long)),
            "0.1"
        );
        rec.cache_write_count_reported = false;
        assert!(standard_pico(&rec, &rate).is_none());
        rec.pricing_mode = PricingMode::Subscription;
        assert!(standard_pico(&rec, &rate_for_record(&rec).unwrap()).is_some());
    }

    #[test]
    fn api_pricing_restores_published_astra_long_context_rates() {
        let mut rec = sample("gpt-6-astra", 300_000, 200_000, 50_000, 5_000);
        let base = rate_for_record(&rec).unwrap();
        assert!(base.long_context.is_none());
        assert_eq!(base.cache_write_micro_usd_per_mtok, 10_000_000);
        rec.pricing_mode = PricingMode::ApiKey;
        let api = rate_for_record(&rec).unwrap();
        assert!(api.long_context.is_some());
        assert_eq!(api.cache_write_micro_usd_per_mtok, 12_500_000);
    }

    #[test]
    fn codex_cache_writes_have_no_extra_premium_for_all_supported_models() {
        let rec = sample("gpt-5.6-sol", 100_000, 50_000, 20_000, 1_000);
        let rate = rate_for_model(&rec.model).unwrap();
        let (total, long) = standard_pico(&rec, &rate).unwrap();
        assert!(!long);
        // New uncached: 30k * $4/M = $0.12
        // Cache read: 50k * $0.4/M = $0.02
        // Cache written: 20k * $4/M = $0.08 (no separate write surcharge)
        // Output: 1k * $20/M = $0.02.
        assert_eq!(usd_from_pico(total), "0.24");
        assert_eq!(
            usd_from_pico(cache_write_premium_pico(&rec, &rate, long)),
            "0"
        );
        for id in [
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
            "gpt-5.6-cyber",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-6.1-sol",
        ] {
            let rate = rate_for_model(id).unwrap();
            assert_eq!(
                rate.cache_write_micro_usd_per_mtok, rate.input_micro_usd_per_mtok,
                "Codex must not add a cache-write premium for {id}"
            );
        }
    }

    #[test]
    fn absent_cache_write_counter_does_not_change_codex_input_reference_rates() {
        let mut rec = sample("gpt-6-sol", 1_000, 400, 0, 100);
        let rate = rate_for_model(&rec.model).unwrap();
        rec.cache_write_count_reported = false;
        assert!(standard_pico(&rec, &rate).is_some());
        rec.cache_write_count_reported = true;
        assert!(standard_pico(&rec, &rate).is_some());

        let mut old = sample("gpt-5.2", 1_000, 400, 0, 100);
        old.cache_write_count_reported = false;
        assert!(standard_pico(&old, &rate_for_model("gpt-5.2").unwrap()).is_some());
    }

    #[test]
    fn premium_starts_strictly_above_272k_for_enabled_models_only() {
        let small = sample("gpt-6-sol", 272_000, 0, 0, 100);
        let big = sample("gpt-6-sol", 272_001, 0, 0, 100);
        let rate = rate_for_model_in_mode("gpt-6-sol", PricingMode::ApiKey).unwrap();
        assert!(!standard_pico(&small, &rate).unwrap().1);
        assert!(standard_pico(&big, &rate).unwrap().1);
        for id in ["gpt-6.1-sol", "gpt-6-astra"] {
            let record = sample(id, 500_000, 0, 0, 100);
            assert!(
                !standard_pico(&record, &rate_for_model(id).unwrap())
                    .unwrap()
                    .1,
                "{id} must not apply the Codex subscription long-context uplift"
            );
        }
        let mini = sample("gpt-5.4-mini", 300_000, 0, 0, 100);
        assert!(
            !standard_pico(&mini, &rate_for_model("gpt-5.4-mini").unwrap())
                .unwrap()
                .1
        );
    }

    #[test]
    fn cached_pro_tokens_do_not_get_discount() {
        let rec = sample("gpt-5.5-pro", 100_000, 80_000, 0, 20_000);
        let (pico, _) = standard_pico(&rec, &rate_for_model(&rec.model).unwrap()).unwrap();
        assert_eq!(usd_from_pico(pico), "6.6"); // 0.1*30 + 0.02*180
    }

    #[test]
    fn separate_old_and_new_cached_rates() {
        let sol = rate_for_model("gpt-6-sol").unwrap();
        let next = rate_for_model("gpt-6.1-sol").unwrap();
        assert_eq!(sol.cached_micro_usd_per_mtok, 200_000);
        assert_eq!(next.cached_micro_usd_per_mtok, 100_000);
        assert_eq!(next.cache_write_micro_usd_per_mtok, 2_000_000);
    }

    #[test]
    fn unknown_context_of_premium_model_is_not_free_of_surcharge() {
        let mut rec = sample("gpt-6-sol", 100, 0, 0, 10);
        rec.request_context_tokens = None;
        let api = rate_for_model_in_mode("gpt-6-sol", PricingMode::ApiKey).unwrap();
        assert!(standard_pico(&rec, &api).is_none());
        assert!(standard_pico(&rec, &rate_for_model("gpt-6-sol").unwrap()).is_some());
        let old = sample("gpt-5.2", 100, 0, 0, 10);
        assert!(standard_pico(&old, &rate_for_model("gpt-5.2").unwrap()).is_some());
    }
    #[test]
    fn new_models_use_independent_rates_for_each_mode() {
        for (id, input, cached, write, output, sub_fast) in [
            (
                "gpt-6.2-astra",
                8_000_000,
                400_000,
                10_000_000,
                40_000_000,
                20_000,
            ),
            (
                "gpt-6.2-sol",
                2_000_000,
                100_000,
                2_500_000,
                10_000_000,
                20_000,
            ),
            (
                "gpt-6.1-terra",
                1_000_000,
                50_000,
                1_250_000,
                5_000_000,
                25_000,
            ),
        ] {
            let sub = rate_for_model_in_mode(id, PricingMode::Subscription).unwrap();
            let api = rate_for_model_in_mode(id, PricingMode::ApiKey).unwrap();
            assert_eq!(api.input_micro_usd_per_mtok, input);
            assert_eq!(api.cached_micro_usd_per_mtok, cached);
            assert_eq!(api.cache_write_micro_usd_per_mtok, write);
            assert_eq!(api.output_micro_usd_per_mtok, output);
            assert_eq!(sub.cache_write_micro_usd_per_mtok, input);
            assert!(sub.long_context.is_none());
            assert_eq!(api.long_context.unwrap().above_input_tokens, 272_000);
            assert_eq!(sub.service_tiers.fast.unwrap().multiplier_bps, sub_fast);
            assert_eq!(api.service_tiers.fast.unwrap().multiplier_bps, 20_000);
        }
    }

    #[test]
    fn context_configuration_respects_independent_threshold_and_token_multipliers() {
        let mut rec = sample("gpt-6.2-sol", 100, 10, 20, 8);
        let mut rate = rate_for_model_in_mode(&rec.model, PricingMode::ApiKey).unwrap();
        rate.long_context = Some(LongContextRate {
            above_input_tokens: 100,
            multipliers: TokenMultipliers {
                input: 11_000,
                cached_input: 12_000,
                cache_write: 13_000,
                output: 14_000,
            },
        });
        assert!(!standard_pico(&rec, &rate).unwrap().1);
        rec.request_context_tokens = Some(101);
        assert_eq!(standard_pico(&rec, &rate), Some((332_200_000, true)));
    }

    #[test]
    fn tier_uses_model_mode_prompt_limit_and_pacific_promo_cutoff() {
        let mut rec = sample("gpt-6.2-sol", 300_000, 0, 0, 100);
        rec.requested_service_tier = Some("ultrafast".into());
        let sub = rate_for_record(&rec).unwrap();
        assert_eq!(
            service_tier_estimate(&rec, &sub).unwrap().multiplier_bps,
            60_000
        );
        rec.pricing_mode = PricingMode::ApiKey;
        let api = rate_for_record(&rec).unwrap();
        assert!(service_tier_estimate(&rec, &api).is_none());
        for (timestamp, expected) in [
            ("2027-02-28T23:59:59-08:00", 30_000),
            ("2027-03-01T08:00:00Z", 60_000),
        ] {
            rec.timestamp = Some(timestamp.into());
            assert_eq!(
                service_tier_estimate(&rec, &api).unwrap().multiplier_bps,
                expected
            );
        }
        rec.requested_service_tier = Some("priority".into());
        let old = rate_for_model_in_mode("gpt-5.5", PricingMode::ApiKey).unwrap();
        assert!(service_tier_estimate(&rec, &old).is_none());
        rec.request_context_tokens = Some(272_000);
        assert_eq!(
            service_tier_estimate(&rec, &old).unwrap().multiplier_bps,
            25_000
        );
        rec.requested_service_tier = Some("flex".into());
        assert!(service_tier_estimate(&rec, &api).is_none());
        let terra = rate_for_model_in_mode("gpt-6.1-terra", PricingMode::ApiKey).unwrap();
        assert_eq!(
            service_tier_estimate(&rec, &terra).unwrap().multiplier_bps,
            5_000
        );
    }
}
