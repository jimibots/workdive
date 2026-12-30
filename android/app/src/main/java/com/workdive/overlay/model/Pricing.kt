package com.workdive.overlay.model

import java.util.Locale
import kotlin.math.max

/** Token counts reported by an OpenAI-compatible `usage` block. */
data class TokenUsage(
    val inputTokens: Long = 0L,
    val cachedTokens: Long = 0L,
    val outputTokens: Long = 0L,
)

/** One flat text tariff: nano-USD per token (1 micro-USD = 1000 nano-USD). */
data class Tariff(val freshInNano: Long, val cachedInNano: Long, val outNano: Long) {
    fun quoteMicroUsd(usage: TokenUsage): Long {
        val input = usage.inputTokens.coerceAtLeast(0L)
        val cached = usage.cachedTokens.coerceIn(0L, input)
        val output = usage.outputTokens.coerceAtLeast(0L)
        val nanos = (input - cached) * freshInNano + cached * cachedInNano + output * outNano
        return (nanos + 999) / 1000
    }
}

/**
 * Android mirror of the desktop `telemetry::pricing` rules:
 *
 * - DeepSeek charges double during its peak windows (01:00-04:00 and 06:00-10:00 UTC on
 *   weekdays). Public-holiday exceptions are not modelled; the estimate may be high,
 *   never low.
 * - A model missing from the built-in catalog is priced at the dearest published tariff
 *   when estimating a budget, never as free.
 */
object Pricing {
    /** gpt-4o: the dearest flat text tariff in the built-in catalog. */
    private val GPT4O = Tariff(freshInNano = 2500, cachedInNano = 1250, outNano = 10_000)
    private val GPT5 = Tariff(freshInNano = 1250, cachedInNano = 125, outNano = 10_000)
    private val DEEPSEEK = Tariff(freshInNano = 300, cachedInNano = 6, outNano = 1200)

    /** The modality tariff (gemini live) exceeds the flat text tariffs on audio; text-only never does. */
    private const val MODALITY_TEXT_IN = 750L
    private const val MODALITY_TEXT_OUT = 4500L

    fun baseTariff(model: String): Tariff? = when (normalize(model)) {
        "deepseek-chat", "deepseek-reasoner" -> DEEPSEEK
        "gpt-4o" -> GPT4O
        "gpt-5" -> GPT5
        else -> null
    }

    private fun normalize(model: String): String =
        model.trim().lowercase(Locale.US).substringAfterLast('/')

    fun isDeepSeek(model: String): Boolean = normalize(model).startsWith("deepseek")

    /** Deterministic (off-peak) quote, or null when the model is not in the catalog. */
    fun quoteMicroUsd(model: String, usage: TokenUsage): Long? =
        baseTariff(model)?.quoteMicroUsd(usage)

    /** Time-aware quote used when a call is recorded. */
    fun quoteMicroUsdAt(model: String, usage: TokenUsage, atMs: Long): Long? {
        val base = quoteMicroUsd(model, usage) ?: return null
        return if (isDeepSeek(model) && deepSeekPeak(atMs)) base * 2 else base
    }

    /** Weekday in UTC and inside 01:00-04:00 or 06:00-10:00 UTC. */
    fun deepSeekPeak(atMs: Long): Boolean {
        val minutes = Math.floorMod(atMs / 60_000L, 24L * 60L)
        val hour = minutes / 60L
        val days = Math.floorDiv(atMs, 86_400_000L)
        // 1970-01-01 was a Thursday (index 3 in Monday-based weeks).
        val weekday = Math.floorMod(days + 3L, 7L)
        return weekday < 5L && (hour in 1L..3L || hour in 6L..9L)
    }

    /** Upper bound for a model the catalog does not know (dearest published tariff). */
    fun worstCaseMicroUsd(usage: TokenUsage): Long {
        val input = usage.inputTokens.coerceAtLeast(0L)
        val output = usage.outputTokens.coerceAtLeast(0L)
        val flat = GPT4O.quoteMicroUsd(usage)
        val modality = (input * MODALITY_TEXT_IN + output * MODALITY_TEXT_OUT + 999) / 1000
        return max(flat, modality)
    }

    /** Quote a call, falling back to the worst case for unknown models. */
    fun quoteOrWorstCase(model: String, usage: TokenUsage, atMs: Long): Pair<Long, Boolean> {
        val known = quoteMicroUsdAt(model, usage, atMs)
        return if (known != null) known to true else worstCaseMicroUsd(usage) to false
    }

    /** Human-readable USD amount; micro-USD input. */
    fun formatUsd(microUsd: Long): String {
        val micro = microUsd.coerceAtLeast(0L)
        return if (micro < 10_000L) String.format(Locale.US, "$%.5f", micro / 1_000_000.0)
        else String.format(Locale.US, "$%.4f", micro / 1_000_000.0)
    }
}
