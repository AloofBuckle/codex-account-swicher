//! Auditable rate snapshot. The two rows per exact model are independent;
//! no mode derives prices, thresholds, or routing rules from the other.
use super::{
    LongContextRate, ModelRate, PricingMode, ServiceTierRates, TierRate, TokenMultipliers,
};

const CODEX: &str = "https://learn.chatgpt.com/docs/pricing";
pub(super) const CODEX_SPEED: &str = "https://learn.chatgpt.com/docs/pricing#speed-multipliers";
pub(super) const API_FAST: &str = "https://openai.com/api-fast-mode/";
pub(super) const API_SPEED: &str = "https://developers.openai.com/api/docs/pricing";

// Constructor has no implied long-context or service-tier rules.
const fn rate(
    canonical_id: &'static str,
    [input, cached, write, output]: [u64; 4],
    long_context: Option<LongContextRate>,
    service_tiers: ServiceTierRates,
    source_url: &'static str,
) -> ModelRate {
    ModelRate {
        canonical_id,
        input_micro_usd_per_mtok: input,
        cached_micro_usd_per_mtok: cached,
        cache_write_micro_usd_per_mtok: write,
        output_micro_usd_per_mtok: output,
        long_context,
        service_tiers,
        source_url,
    }
}

const fn context(
    above_input_tokens: u64,
    [input, cached_input, cache_write, output]: [u32; 4],
) -> Option<LongContextRate> {
    Some(LongContextRate {
        above_input_tokens,
        multipliers: TokenMultipliers {
            input,
            cached_input,
            cache_write,
            output,
        },
    })
}

const fn tier(multiplier_bps: u32, max_input_tokens: Option<u64>) -> Option<TierRate> {
    Some(TierRate {
        multiplier_bps,
        max_input_tokens,
        scheduled_change: None,
    })
}

// March 1, 2027, 00:00 Pacific is 08:00 UTC (UTC−08:00).
const ULTRA_API_62: Option<TierRate> = Some(TierRate {
    multiplier_bps: 30_000,
    max_input_tokens: None,
    scheduled_change: Some((1_803_888_000, 60_000)),
});

const fn tiers(
    fast: Option<TierRate>,
    ultrafast: Option<TierRate>,
    flex: Option<TierRate>,
    batch: Option<TierRate>,
) -> ServiceTierRates {
    ServiceTierRates {
        fast,
        ultrafast,
        flex,
        batch,
    }
}

/// Exact, case-sensitive IDs and documented aliases only.
pub fn rate_for_model_in_mode(model_id: &str, mode: PricingMode) -> Option<ModelRate> {
    let (subscription, api) = match model_id {
        "gpt-5.2" | "gpt-5.2-2025-12-11" => (
            rate(
                "gpt-5.2",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.2",
            ),
            rate(
                "gpt-5.2",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(tier(20_000, None), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.2",
            ),
        ),
        "gpt-5.2-codex" => (
            rate(
                "gpt-5.2-codex",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.2-codex",
            ),
            rate(
                "gpt-5.2-codex",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.2-codex",
            ),
        ),
        "gpt-5.2-chat-latest" => (
            rate(
                "gpt-5.2-chat-latest",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.2-chat-latest",
            ),
            rate(
                "gpt-5.2-chat-latest",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.2-chat-latest",
            ),
        ),
        "gpt-5.2-pro" | "gpt-5.2-pro-2025-12-11" => (
            rate(
                "gpt-5.2-pro",
                [21_000_000, 21_000_000, 21_000_000, 168_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.2-pro",
            ),
            rate(
                "gpt-5.2-pro",
                [21_000_000, 21_000_000, 21_000_000, 168_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.2-pro",
            ),
        ),
        "gpt-5.3-codex" => (
            rate(
                "gpt-5.3-codex",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                CODEX,
            ),
            rate(
                "gpt-5.3-codex",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.3-codex",
            ),
        ),
        "gpt-5.3-chat-latest" => (
            rate(
                "gpt-5.3-chat-latest",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.3-chat-latest",
            ),
            rate(
                "gpt-5.3-chat-latest",
                [1_750_000, 175_000, 1_750_000, 14_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.3-chat-latest",
            ),
        ),
        "gpt-5.4" | "gpt-5.4-2026-03-05" => (
            rate(
                "gpt-5.4",
                [2_500_000, 250_000, 2_500_000, 15_000_000],
                None,
                tiers(tier(20_000, None), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.4",
            ),
            rate(
                "gpt-5.4",
                [2_500_000, 250_000, 2_500_000, 15_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(tier(20_000, Some(272_000)), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.4",
            ),
        ),
        "gpt-5.4-mini" | "gpt-5.4-mini-2026-03-17" => (
            rate(
                "gpt-5.4-mini",
                [750_000, 75_000, 750_000, 4_500_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.4-mini",
            ),
            rate(
                "gpt-5.4-mini",
                [750_000, 75_000, 750_000, 4_500_000],
                None,
                tiers(tier(20_000, Some(272_000)), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.4-mini",
            ),
        ),
        "gpt-5.4-nano" | "gpt-5.4-nano-2026-03-17" => (
            rate(
                "gpt-5.4-nano",
                [200_000, 20_000, 200_000, 1_250_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.4-nano",
            ),
            rate(
                "gpt-5.4-nano",
                [200_000, 20_000, 200_000, 1_250_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.4-nano",
            ),
        ),
        "gpt-5.4-pro" | "gpt-5.4-pro-2026-03-05" => (
            rate(
                "gpt-5.4-pro",
                [30_000_000, 30_000_000, 30_000_000, 180_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.4-pro",
            ),
            rate(
                "gpt-5.4-pro",
                [30_000_000, 30_000_000, 30_000_000, 180_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.4-pro",
            ),
        ),
        "gpt-5.5" | "gpt-5.5-2026-04-23" => (
            rate(
                "gpt-5.5",
                [5_000_000, 500_000, 5_000_000, 30_000_000],
                None,
                tiers(tier(25_000, None), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.5",
            ),
            rate(
                "gpt-5.5",
                [5_000_000, 500_000, 5_000_000, 30_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(tier(25_000, Some(272_000)), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.5",
            ),
        ),
        "gpt-5.5-pro" | "gpt-5.5-pro-2026-04-23" => (
            rate(
                "gpt-5.5-pro",
                [30_000_000, 30_000_000, 30_000_000, 180_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.5-pro",
            ),
            rate(
                "gpt-5.5-pro",
                [30_000_000, 30_000_000, 30_000_000, 180_000_000],
                None,
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.5-pro",
            ),
        ),
        "gpt-5.6" | "gpt-5.6-sol" => (
            rate(
                "gpt-5.6-sol",
                [4_000_000, 400_000, 4_000_000, 20_000_000],
                None,
                tiers(tier(25_000, None), None, None, None),
                CODEX,
            ),
            rate(
                "gpt-5.6-sol",
                [4_000_000, 400_000, 5_000_000, 20_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(tier(20_000, None), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.6-sol",
            ),
        ),
        "gpt-5.6-terra" => (
            rate(
                "gpt-5.6-terra",
                [2_000_000, 200_000, 2_000_000, 12_000_000],
                None,
                tiers(tier(25_000, None), None, None, None),
                CODEX,
            ),
            rate(
                "gpt-5.6-terra",
                [2_000_000, 200_000, 2_500_000, 12_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(tier(20_000, None), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.6-terra",
            ),
        ),
        "gpt-5.6-luna" => (
            rate(
                "gpt-5.6-luna",
                [200_000, 20_000, 200_000, 1_200_000],
                None,
                tiers(tier(25_000, None), None, None, None),
                CODEX,
            ),
            rate(
                "gpt-5.6-luna",
                [200_000, 20_000, 250_000, 1_200_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(tier(20_000, None), None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.6-luna",
            ),
        ),
        "gpt-5.6-cyber" => (
            rate(
                "gpt-5.6-cyber",
                [12_500_000, 1_250_000, 12_500_000, 75_000_000],
                None,
                tiers(None, None, None, None),
                CODEX,
            ),
            rate(
                "gpt-5.6-cyber",
                [12_500_000, 1_250_000, 15_625_000, 75_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(None, None, None, None),
                "https://developers.openai.com/api/docs/models/gpt-5.6-cyber",
            ),
        ),
        "gpt-6-astra" => (
            rate(
                "gpt-6-astra",
                [10_000_000, 1_000_000, 10_000_000, 50_000_000],
                None,
                tiers(tier(25_000, None), tier(80_000, None), None, None),
                CODEX,
            ),
            rate(
                "gpt-6-astra",
                [10_000_000, 1_000_000, 12_500_000, 50_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(
                    tier(20_000, None),
                    tier(60_000, None),
                    tier(5_000, None),
                    tier(5_000, None),
                ),
                "https://developers.openai.com/api/docs/models/gpt-6-astra",
            ),
        ),
        "gpt-6-sol" => (
            rate(
                "gpt-6-sol",
                [2_000_000, 200_000, 2_000_000, 10_000_000],
                None,
                tiers(tier(25_000, None), None, None, None),
                CODEX,
            ),
            rate(
                "gpt-6-sol",
                [2_000_000, 200_000, 2_500_000, 10_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(
                    tier(20_000, None),
                    None,
                    tier(5_000, None),
                    tier(5_000, None),
                ),
                "https://developers.openai.com/api/docs/models/gpt-6-sol",
            ),
        ),
        "gpt-6-luna" => (
            rate(
                "gpt-6-luna",
                [100_000, 10_000, 100_000, 500_000],
                None,
                tiers(tier(25_000, None), None, None, None),
                CODEX,
            ),
            rate(
                "gpt-6-luna",
                [100_000, 10_000, 125_000, 500_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(
                    tier(20_000, None),
                    None,
                    tier(5_000, None),
                    tier(5_000, None),
                ),
                "https://developers.openai.com/api/docs/models/gpt-6-luna",
            ),
        ),
        "gpt-6.1-sol" => (
            rate(
                "gpt-6.1-sol",
                [2_000_000, 100_000, 2_000_000, 10_000_000],
                None,
                tiers(tier(25_000, None), tier(80_000, None), None, None),
                CODEX,
            ),
            rate(
                "gpt-6.1-sol",
                [2_000_000, 100_000, 2_500_000, 10_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(
                    tier(20_000, None),
                    tier(60_000, None),
                    tier(5_000, None),
                    tier(5_000, None),
                ),
                "https://developers.openai.com/api/docs/models/gpt-6.1-sol",
            ),
        ),
        "gpt-6.1-terra" => (
            rate(
                "gpt-6.1-terra",
                [1_000_000, 50_000, 1_000_000, 5_000_000],
                None,
                tiers(tier(25_000, None), None, None, None),
                CODEX,
            ),
            rate(
                "gpt-6.1-terra",
                [1_000_000, 50_000, 1_250_000, 5_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(
                    tier(20_000, None),
                    None,
                    tier(5_000, None),
                    tier(5_000, None),
                ),
                "https://developers.openai.com/api/docs/models/gpt-6.1-terra",
            ),
        ),
        "gpt-6.2-sol" => (
            rate(
                "gpt-6.2-sol",
                [2_000_000, 100_000, 2_000_000, 10_000_000],
                None,
                tiers(tier(20_000, None), tier(60_000, None), None, None),
                CODEX,
            ),
            rate(
                "gpt-6.2-sol",
                [2_000_000, 100_000, 2_500_000, 10_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(tier(20_000, None), ULTRA_API_62, None, tier(5_000, None)),
                "https://developers.openai.com/api/docs/models/gpt-6.2-sol",
            ),
        ),
        "gpt-6.2-astra" => (
            rate(
                "gpt-6.2-astra",
                [8_000_000, 400_000, 8_000_000, 40_000_000],
                None,
                tiers(tier(20_000, None), tier(60_000, None), None, None),
                CODEX,
            ),
            rate(
                "gpt-6.2-astra",
                [8_000_000, 400_000, 10_000_000, 40_000_000],
                context(272_000, [20_000, 20_000, 20_000, 15_000]),
                tiers(tier(20_000, None), ULTRA_API_62, None, tier(5_000, None)),
                "https://developers.openai.com/api/docs/models/gpt-6.2-astra",
            ),
        ),
        _ => return None,
    };
    Some(match mode {
        PricingMode::Subscription => subscription,
        PricingMode::ApiKey => api,
    })
}
