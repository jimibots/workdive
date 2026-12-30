package com.workdive.overlay.agent

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withTimeoutOrNull

/**
 * The checkpoint surface the agent loop consults between steps.
 *
 * Same idea as the desktop `takeover_pauses` gate: the phone belongs to the operator.
 * Touching the screen, pressing a hardware key, switching the screen off or coming back
 * to the WorkDive screen pauses a running turn at the next checkpoint (never mid-tool),
 * and Resume continues from the paused turn. A wait for `step`/`user` also wakes on the
 * operator's next interaction.
 */
interface AgentGate {
    /**
     * Suspends while paused; returns true when the checkpoint actually waited on a
     * pause (the caller should then refresh its view of the screen).
     */
    suspend fun checkpoint(): Boolean

    /** Monotonic counter of physical operator interactions. */
    fun wakeSeq(): Long

    /** Suspends until [wakeSeq] passes [since], or [timeoutMs] elapses; true when woken. */
    suspend fun awaitWake(since: Long, timeoutMs: Long): Boolean
}

object TurnControl : AgentGate {
    enum class Phase { RUNNING, PAUSED }

    private val _phase = MutableStateFlow(Phase.RUNNING)
    val phase: StateFlow<Phase> = _phase.asStateFlow()

    private val wake = MutableStateFlow(0L)

    /** Observed by the foreground service to refresh its notification. */
    @Volatile
    var listener: ((Phase, String) -> Unit)? = null

    /** `[control] takeover_pauses` equivalent; the operator's input pauses a turn by default. */
    @Volatile
    var enabled: Boolean = true

    @Volatile
    var pauseReason: String = ""
        private set

    /** Called when a new agent session starts. */
    fun reset() {
        pauseReason = ""
        _phase.value = Phase.RUNNING
    }

    /**
     * Pause a running turn once; returns true when the phase actually changed. A pause
     * requested while takeover pausing is disabled is still honoured when [force] is set
     * (screen-off always pauses).
     */
    fun pause(reason: String, force: Boolean = false): Boolean {
        if (_phase.value != Phase.RUNNING) return false
        if (!force && !enabled) return false
        pauseReason = reason
        _phase.value = Phase.PAUSED
        AgentSession.paused(reason)
        listener?.invoke(Phase.PAUSED, reason)
        return true
    }

    /** Resumes a paused turn; returns true when the phase actually changed. */
    fun resume(): Boolean {
        if (_phase.value != Phase.PAUSED) return false
        pauseReason = ""
        _phase.value = Phase.RUNNING
        AgentSession.resumed()
        listener?.invoke(Phase.RUNNING, "")
        return true
    }

    /** Records a physical operator interaction (also wakes `wait for step|user`). */
    fun wake() {
        wake.update { it + 1 }
    }

    override fun wakeSeq(): Long = wake.value

    override suspend fun checkpoint(): Boolean {
        if (_phase.value == Phase.RUNNING) return false
        _phase.first { it == Phase.RUNNING }
        return true
    }

    override suspend fun awaitWake(since: Long, timeoutMs: Long): Boolean =
        withTimeoutOrNull(timeoutMs.coerceAtLeast(0L)) {
            wake.first { it > since }
        } != null
}

/**
 * Pure rule deciding when a physical operator action takes the turn out of the agent's
 * hands. Mirrors the desktop takeover gate: any of these pauses a running turn.
 */
object TakeoverPolicy {
    /** What the operator just did. */
    enum class Action(val reason: String) {
        TOUCH("触摸屏幕"),
        KEY("按键"),
        SCREEN_OFF("屏幕已关闭"),
        BACK_TO_APP("回到应用"),
    }

    /**
     * A reason string when [action] should pause the running turn, or null when the
     * action is the agent's own input ([agentInput]) or the turn is not running.
     */
    fun pauseReason(action: Action, agentInput: Boolean, turnRunning: Boolean, takeoverEnabled: Boolean): String? {
        if (!turnRunning) return null
        // Touches and clicks produced by the agent's own gesture dispatch are not the operator.
        if (agentInput && action == Action.TOUCH) return null
        // A dark screen always pauses: the agent cannot see and must not keep acting blind.
        if (action == Action.SCREEN_OFF) return action.reason
        if (!takeoverEnabled) return null
        return action.reason
    }
}
