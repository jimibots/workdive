use crate::{
    config::ProviderConfig,
    models::{CapabilityRole, Catalog, EnginePresetId, brain::Usage},
};

/// Historical records carry a preset ID and model, without an endpoint.
/// Route admission uses the actual disclosure tier from RoutePlan.
///
/// Deterministic: the standard (off-peak) tariff. Time-dependent peak pricing
/// lives in [`quote_micro_usd_at`], used when a record is written.
pub fn quote_micro_usd(provider: &str, model: &str, usage: &Usage) -> Option<u64> {
    base_quote(provider, model, usage)
}

/// Time-aware quote: DeepSeek charges double during its peak windows
/// (01:00-04:00 and 06:00-10:00 UTC on working days — the SayHand ledger
/// convention). Public-holiday exceptions are not modelled; the estimate may
/// be high, never low.
pub fn quote_micro_usd_at(provider: &str, model: &str, usage: &Usage, at_ms: u64) -> Option<u64> {
    let base = base_quote(provider, model, usage)?;
    let kind = engine_kind(provider);
    if kind == EnginePresetId::DeepSeek && deepseek_peak(at_ms) {
        return Some(base.saturating_mul(2));
    }
    Some(base)
}

fn engine_kind(provider: &str) -> EnginePresetId {
    let kind = match provider {
        "local" => return EnginePresetId::Custom,
        "deepseek-reasoner" => "deepseek",
        "qwen" | "qwen3.8-omni-flash-realtime" => "qwen-omni-realtime",
        other => other,
    };
    EnginePresetId::from_kind(kind)
}

/// Weekday in UTC and inside 01:00-04:00 or 06:00-10:00 UTC.
pub fn deepseek_peak(at_ms: u64) -> bool {
    let minutes = (at_ms / 60_000) % (24 * 60);
    let hour = minutes / 60;
    let days = at_ms / 86_400_000;
    // 1970-01-01 was a Thursday (index 3 in Monday-based weeks).
    let weekday = (days + 3) % 7;
    weekday < 5 && ((1..4).contains(&hour) || (6..10).contains(&hour))
}

/// The dearest published tariff, used to bound routes whose model is not in
/// the catalog. Mirrors SayHand's "a model nobody knows is counted as the
/// dearest one": the budget must not under-count an unpriced model.
pub fn worst_case_micro_usd(usage: &Usage) -> u64 {
    use crate::models::Tariff;
    // gpt-4o is the highest flat text tariff in the builtin catalog; the
    // modality tariff exceeds it on audio, so use the larger of both.
    let flat = Tariff::Flat {
        fresh_in_nano: 2_500,
        cached_in_nano: 1_250,
        out_nano: 10_000,
    }
    .quote_micro_usd(usage);
    let live = Tariff::Modality {
        text_in_nano: 750,
        image_in_nano: 1_000,
        audio_in_nano: 3_000,
        text_out_nano: 4_500,
        audio_out_nano: 12_000,
    }
    .quote_micro_usd(usage);
    flat.max(live)
}

fn base_quote(provider: &str, model: &str, usage: &Usage) -> Option<u64> {
    let kind = match provider {
        "local" => return Some(0),
        "deepseek-reasoner" => "deepseek",
        "qwen" | "qwen3.8-omni-flash-realtime" => "qwen-omni-realtime",
        other => other,
    };
    let engine = EnginePresetId::from_kind(kind);
    if engine.is_known_local_engine() {
        return Some(0);
    }
    let role = match kind {
        "openai-transcribe" | "openai-transcription" | "openai-stt" => CapabilityRole::Speech,
        "openai-grounding" => CapabilityRole::Motor,
        "openai-decisions" => CapabilityRole::Decide,
        _ => CapabilityRole::Brain,
    };
    let mut provider = ProviderConfig {
        kind: kind.into(),
        ..Default::default()
    };
    // A ledger record has no workspace ID. Resolve the preset's regional
    // origin before looking up the model, without validating a live connection.
    if engine == EnginePresetId::Qwen {
        provider.endpoint = provider.profile().endpoint;
    }
    provider.model = Some(model.into());
    let route = Catalog::builtin()
        .resolve_provider(kind, &provider, role)
        .ok()?;
    Some(route.tariff?.quote_micro_usd(usage))
}

pub fn format_cost(known_micro_usd: u64, has_unknown: bool) -> String {
    if has_unknown && known_micro_usd == 0 {
        return "Unknown".into();
    }
    let suffix = if has_unknown { " + Unknown" } else { "" };
    format!(
        "${}.{:06}{suffix}",
        known_micro_usd / 1_000_000,
        known_micro_usd % 1_000_000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage() -> Usage {
        Usage {
            input_tokens: 1_000,
            output_tokens: 100,
            ..Default::default()
        }
    }

    #[test]
    fn deepseek_peak_hours_double_the_quote_on_weekdays_only() {
        // 2026-12-24 is a Thursday.
        let base = quote_micro_usd_at("deepseek", "deepseek-chat", &usage(), 1_798_070_400_000); // 00:00 UTC
        let peak = quote_micro_usd_at(
            "deepseek",
            "deepseek-chat",
            &usage(),
            1_798_070_400_000 + 2 * 3_600_000,
        ); // 02:00 UTC
        assert_eq!(base, Some(420));
        assert_eq!(peak, Some(840));
        // 05:00 UTC is between the two windows.
        let between = quote_micro_usd_at(
            "deepseek",
            "deepseek-chat",
            &usage(),
            1_798_070_400_000 + 5 * 3_600_000,
        );
        assert_eq!(between, Some(420));
        // Saturday 2026-12-26 02:00 UTC is not peak.
        let saturday = quote_micro_usd_at(
            "deepseek",
            "deepseek-chat",
            &usage(),
            1_798_070_400_000 + 2 * 86_400_000 + 2 * 3_600_000,
        );
        assert_eq!(saturday, Some(420));
        // Other providers never double.
        let openai = quote_micro_usd_at(
            "openai",
            "gpt-4o",
            &usage(),
            1_798_070_400_000 + 2 * 3_600_000,
        );
        assert_eq!(openai, Some(3_500));
    }

    #[test]
    fn an_unknown_model_is_estimated_at_the_dearest_published_tariff() {
        let known = quote_micro_usd("openai", "gpt-4o", &usage()).unwrap();
        let estimate = worst_case_micro_usd(&usage());
        assert!(
            estimate >= known,
            "worst case {estimate} must not be below the dearest known quote {known}"
        );
        // Audio tariffs dominate text-only usage; a modality usage is priced at least as high.
        let audio = Usage {
            audio_input_tokens: 1_000,
            audio_output_tokens: 100,
            ..Default::default()
        };
        assert!(
            worst_case_micro_usd(&audio)
                >= quote_micro_usd("gemini", "gemini-4-live", &audio).unwrap()
        );
    }
}
