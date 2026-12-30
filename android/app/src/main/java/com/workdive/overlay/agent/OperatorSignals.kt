package com.workdive.overlay.agent

import android.os.SystemClock

/**
 * Bridges physical phone signals (taps/clicks/scrolls on other apps, hardware keys,
 * screen-off) to [TurnControl].
 *
 * The accessibility service feeds it; it decides whether a signal belongs to the
 * operator or to the agent's own gesture dispatch (a short settle window after every
 * dispatch, so the agent's own taps never pause its own turn).
 */
object OperatorSignals {
    /** Set while the agent is dispatching a gesture; events inside count as the agent's. */
    @Volatile
    private var agentWindowUntil: Long = 0L

    /** Set by the active session: reports turn state and whether takeover is switched on. */
    @Volatile
    var sessionActive: () -> Boolean = { false }

    @Volatile
    var listener: ((String) -> Unit)? = null

    /** Mark the start of an agent-driven gesture or global action. */
    fun agentGesture(settleMs: Long = 900L) {
        agentWindowUntil = SystemClock.uptimeMillis() + settleMs
    }

    /** True right after an agent gesture; user events in that window are attributed to it. */
    fun inAgentWindow(): Boolean = SystemClock.uptimeMillis() < agentWindowUntil

    /** True when the accessibility event package is our own app (the user is back in WorkDive). */
    fun fromSelfPackage(pkg: String?, selfPackage: String): Boolean =
        pkg != null && pkg == selfPackage

    /**
     * Called by the accessibility service. [kind] is "tap", "scroll" or "key". A signal
     * inside the agent window or from our own package is ignored here (the app's own
     * onResume handles "came back to the app").
     */
    fun onPhysical(kind: String, pkg: String?, selfPackage: String) {
        if (kind == "key") {
            // Hardware keys are always the operator's; they also never come from a gesture.
            TurnControl.wake()
            if (sessionActive()) {
                val reason = TakeoverPolicy.pauseReason(
                    TakeoverPolicy.Action.KEY, agentInput = false,
                    turnRunning = true, takeoverEnabled = TurnControl.enabled,
                )
                if (reason != null && TurnControl.pause(reason)) listener?.invoke(reason)
            }
            return
        }
        if (inAgentWindow() || fromSelfPackage(pkg, selfPackage)) return
        TurnControl.wake()
        if (!sessionActive()) return
        val action = if (kind == "scroll") TakeoverPolicy.Action.TOUCH else TakeoverPolicy.Action.TOUCH
        val reason = TakeoverPolicy.pauseReason(
            action, agentInput = false, turnRunning = true, takeoverEnabled = TurnControl.enabled,
        )
        if (reason != null && TurnControl.pause(reason)) listener?.invoke(reason)
    }

    /** Screen switched off while a turn is running: always pauses, takeover switch or not. */
    fun onScreenOff() {
        if (!sessionActive()) return
        val reason = TakeoverPolicy.pauseReason(
            TakeoverPolicy.Action.SCREEN_OFF, agentInput = false,
            turnRunning = true, takeoverEnabled = TurnControl.enabled,
        )
        if (reason != null && TurnControl.pause(reason, force = true)) listener?.invoke(reason)
    }

    /** The user came back to the WorkDive screen while a turn was running. */
    fun onReturnToApp() {
        if (!sessionActive()) return
        TurnControl.wake()
        val reason = TakeoverPolicy.pauseReason(
            TakeoverPolicy.Action.BACK_TO_APP, agentInput = false,
            turnRunning = true, takeoverEnabled = TurnControl.enabled,
        )
        if (reason != null && TurnControl.pause(reason)) listener?.invoke(reason)
    }

    fun reset() {
        agentWindowUntil = 0L
    }
}
