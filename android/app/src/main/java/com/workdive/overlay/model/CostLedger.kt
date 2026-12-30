package com.workdive.overlay.model

import org.json.JSONObject
import java.io.File

/** Totals derived from the persisted ledger. */
data class CostSummary(
    val todayMicroUsd: Long = 0L,
    val totalMicroUsd: Long = 0L,
    val calls: Int = 0,
    val unknownCalls: Int = 0,
)

/**
 * Append-only spend ledger, the Android counterpart of the desktop telemetry ledger.
 *
 * One JSON line per model call in `files/ledger/costs.jsonl`. Daily and lifetime limits
 * are checked against the ledger, so restarting the app cannot reset a spent budget.
 * An unpriced model is recorded at the dearest published tariff and flagged `known=false`.
 */
class CostLedger(private val file: File?) {
    private data class Entry(
        val atMs: Long,
        val model: String,
        val input: Long,
        val cached: Long,
        val output: Long,
        val microUsd: Long,
        val known: Boolean,
    )

    private val entries = ArrayList<Entry>()
    private var loaded = false

    @Synchronized
    private fun ensureLoaded() {
        if (loaded) return
        loaded = true
        val f = file ?: return
        if (!f.isFile) return
        runCatching {
            f.readLines().forEach { line ->
                if (line.isBlank()) return@forEach
                val o = runCatching { JSONObject(line) }.getOrNull() ?: return@forEach
                entries.add(
                    Entry(
                        atMs = o.optLong("at", 0L),
                        model = o.optString("model", ""),
                        input = o.optLong("in", 0L),
                        cached = o.optLong("cached", 0L),
                        output = o.optLong("out", 0L),
                        microUsd = o.optLong("micro", 0L),
                        known = o.optBoolean("known", false),
                    ),
                )
            }
        }
    }

    /** Record one completed call at [atMs]; returns the charged micro-USD. */
    @Synchronized
    fun record(model: String, usage: TokenUsage, atMs: Long): Long {
        ensureLoaded()
        val (cost, known) = Pricing.quoteOrWorstCase(model, usage, atMs)
        val e = Entry(atMs, model, usage.inputTokens, usage.cachedTokens, usage.outputTokens, cost, known)
        entries.add(e)
        val f = file
        if (f != null) {
            runCatching {
                f.parentFile?.mkdirs()
                f.appendText(JSONObject()
                    .put("at", e.atMs).put("model", e.model)
                    .put("in", e.input).put("cached", e.cached).put("out", e.output)
                    .put("micro", e.microUsd).put("known", e.known)
                    .toString() + "\n")
            }
        }
        return cost
    }

    @Synchronized
    fun summary(nowMs: Long): CostSummary {
        ensureLoaded()
        val today = Math.floorDiv(nowMs, 86_400_000L)
        var todayMicro = 0L
        var totalMicro = 0L
        var unknown = 0
        for (e in entries) {
            totalMicro += e.microUsd
            if (Math.floorDiv(e.atMs, 86_400_000L) == today) todayMicro += e.microUsd
            if (!e.known) unknown++
        }
        return CostSummary(todayMicro, totalMicro, entries.size, unknown)
    }

    /**
     * Fail-closed check before a model call. [dailyLimitMicro] / [totalLimitMicro] are
     * null when unlimited. Returns a user-facing reason when the call must not run.
     */
    @Synchronized
    fun blockReason(nowMs: Long, dailyLimitMicro: Long?, totalLimitMicro: Long?): String? {
        val s = summary(nowMs)
        if (dailyLimitMicro != null && s.todayMicroUsd >= dailyLimitMicro) {
            return "今日费用已达上限（${Pricing.formatUsd(s.todayMicroUsd)} / ${Pricing.formatUsd(dailyLimitMicro)}）"
        }
        if (totalLimitMicro != null && s.totalMicroUsd >= totalLimitMicro) {
            return "累计费用已达上限（${Pricing.formatUsd(s.totalMicroUsd)} / ${Pricing.formatUsd(totalLimitMicro)}）"
        }
        return null
    }

    /** Forget all entries in memory and on disk. */
    @Synchronized
    fun clear() {
        ensureLoaded()
        entries.clear()
        file?.let { runCatching { if (it.exists()) it.delete() } }
    }

    companion object {
        const val FILE_NAME = "costs.jsonl"
        const val DIR_NAME = "ledger"
    }
}
