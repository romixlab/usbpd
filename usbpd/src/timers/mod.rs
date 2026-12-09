//! Timers that are used by the protocol layer and policy engine.

/// The timer trait to implement by the user application.
pub trait Timer {
    /// Expire after the specified number of milliseconds.
    fn after_millis(milliseconds: u64) -> impl Future<Output = ()>;

    /// The duration of a protocol timer, in milliseconds.
    ///
    /// The default is the value [`TimerType::default_ms`] picks from the specified range. Override it to shorten or
    /// stretch single timers, for example as a test knob, without telling timers apart by their duration.
    fn timeout_ms(timer_type: TimerType) -> u64 {
        timer_type.default_ms()
    }
}

use core::future::Future;

/// Types of timers that are used for timeouts.
///
/// Timer names, parameters and values per PD 3.2 Tab. 6.69 and Tab. 6.68.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum TimerType {
    /// BISTContModeTimer (tBISTContMode, 30–60 ms).
    BISTContMode,
    /// ChunkingNotSupportedTimer (tChunkingNotSupported, 40–50 ms).
    ChunkingNotSupported,
    /// ChunkSenderRequestTimer (tChunkSenderRequest, 24–30 ms).
    ChunkSenderRequest,
    /// ChunkSenderResponseTimer (tChunkSenderResponse, 24–30 ms).
    ChunkSenderResponse,
    /// CRCReceiveTimer (tReceive, 0.9–1.1 ms).
    CRCReceive,
    /// DataResetFailTimer (tDataResetFail, 300–400 ms).
    DataResetFail,
    /// DataResetFailUFPTimer (tDataResetFailUFP, 450–550 ms).
    DataResetFailUFP,
    /// DiscoverIdentityTimer (tDiscoverIdentity, 40–50 ms).
    DiscoverIdentity,
    /// HardResetCompleteTimer (tHardResetComplete, 4–5 ms).
    HardResetComplete,
    /// NoResponseTimer (tNoResponse, 4.5–5.5 s).
    NoResponse,
    /// PSHardResetTimer (tPSHardReset, 25–35 ms).
    PSHardReset,
    /// PSSourceOffTimer, SPR Mode (tPSSourceOff, 750–920 ms).
    PSSourceOffSpr,
    /// PSSourceOffTimer, EPR Mode (tPSSourceOff, 1120–1400 ms).
    #[cfg(feature = "epr")]
    PSSourceOffEpr,
    /// PSSourceOnTimer, SPR Mode (tPSSourceOn, 390–480 ms).
    PSSourceOnSpr,
    /// PSTransitionTimer, SPR Mode (tPSTransition, 450–550 ms).
    PSTransitionSpr,
    /// PSTransitionTimer, EPR Mode (tPSTransition, 830–1020 ms).
    #[cfg(feature = "epr")]
    PSTransitionEpr,
    /// SenderResponseTimer (tSenderResponse, 27–33 ms).
    SenderResponse,
    /// SinkEPREnterTimer (tEnterEPR, 450–550 ms).
    #[cfg(feature = "epr")]
    SinkEPREnter,
    /// SinkEPRKeepAliveTimer (tSinkEPRKeepAlive, 0.25–0.5 s).
    #[cfg(feature = "epr")]
    SinkEPRKeepAlive,
    /// SinkPPSPeriodicTimer (tPPSRequest, max 10 s).
    SinkPPSPeriodic,
    /// SinkRequestTimer (tSinkRequest, min 100 ms).
    SinkRequest,
    /// SinkWaitCapTimer (tTypeCSinkWaitCap, 310–620 ms).
    SinkWaitCap,
    /// SourceCapabilityTimer (tTypeCSendSourceCap, 100–200 ms).
    SourceCapability,
    /// SourceEPRKeepAliveTimer (tSourceEPRKeepAlive, 0.75–1.0 s).
    #[cfg(feature = "epr")]
    SourceEPRKeepAlive,
    /// SourcePPSCommTimer (tPPSTimeout, 12–15 s).
    SourcePPSComm,
    /// SinkTxTimer (tSinkTx, 16–20 ms).
    SinkTx,
    /// SwapSourceStartTimer (tSwapSourceStart, min 20 ms).
    SwapSourceStart,
    /// VCONNDischargeTimer (tVCONNSourceDischarge, 160–240 ms).
    VCONNDischarge,
    /// VCONNOnTimer (tVCONNSourceTimeout, 100–200 ms).
    VCONNOn,
    /// VDMModeEntryTimer (tVDMWaitModeEntry, 40–50 ms).
    VDMModeEntry,
    /// VDMModeExitTimer (tVDMWaitModeExit, 40–50 ms).
    VDMModeExit,
    /// VDMResponseTimer (tVDMSenderResponse, 24–30 ms).
    VDMResponse,
}

impl TimerType {
    /// The duration of this timer in milliseconds: a fixed value within the range of PD 3.2 Tab. 6.68.
    pub const fn default_ms(self) -> u64 {
        match self {
            TimerType::BISTContMode => 45,
            TimerType::ChunkingNotSupported => 45,
            TimerType::ChunkSenderRequest => 27,
            TimerType::ChunkSenderResponse => 27,
            TimerType::CRCReceive => 1,
            TimerType::DataResetFail => 350,
            TimerType::DataResetFailUFP => 500,
            TimerType::DiscoverIdentity => 45,
            TimerType::HardResetComplete => 5,
            TimerType::NoResponse => 5000,
            TimerType::PSHardReset => 30,
            TimerType::PSSourceOffSpr => 835,
            #[cfg(feature = "epr")]
            TimerType::PSSourceOffEpr => 1260,
            TimerType::PSSourceOnSpr => 435,
            TimerType::PSTransitionSpr => 500,
            #[cfg(feature = "epr")]
            TimerType::PSTransitionEpr => 925,
            TimerType::SenderResponse => 30,
            #[cfg(feature = "epr")]
            TimerType::SinkEPREnter => 500,
            #[cfg(feature = "epr")]
            TimerType::SinkEPRKeepAlive => 375,
            TimerType::SinkPPSPeriodic => 5000, // Max. 10 s
            TimerType::SinkRequest => 100,
            TimerType::SinkWaitCap => 465,
            TimerType::SourceCapability => 150,
            #[cfg(feature = "epr")]
            TimerType::SourceEPRKeepAlive => 875,
            TimerType::SourcePPSComm => 13500,
            TimerType::SinkTx => 18,
            TimerType::SwapSourceStart => 20,
            TimerType::VCONNDischarge => 200,
            TimerType::VCONNOn => 150,
            TimerType::VDMModeEntry => 45,
            TimerType::VDMModeExit => 45,
            TimerType::VDMResponse => 27,
        }
    }

    /// Create a new timer for a given type, with the duration [`Timer::timeout_ms`] gives.
    pub fn get_timer<TIMER: Timer>(timer_type: TimerType) -> impl Future<Output = ()> {
        TIMER::after_millis(TIMER::timeout_ms(timer_type))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::{Timer, TimerType};

    std::thread_local! {
        static STARTED_MS: RefCell<std::vec::Vec<u64>> = const { RefCell::new(std::vec::Vec::new()) };
    }

    /// Records the duration of every timer it starts; SenderResponse is stretched to 100 ms.
    struct KnobTimer;

    impl Timer for KnobTimer {
        async fn after_millis(milliseconds: u64) {
            STARTED_MS.with(|started| started.borrow_mut().push(milliseconds));
        }

        fn timeout_ms(timer_type: TimerType) -> u64 {
            match timer_type {
                TimerType::SenderResponse => 100,
                other => other.default_ms(),
            }
        }
    }

    #[test]
    fn timer_override_changes_one_timer_only() {
        embassy_futures::block_on(async {
            TimerType::get_timer::<KnobTimer>(TimerType::SenderResponse).await;
            TimerType::get_timer::<KnobTimer>(TimerType::PSHardReset).await;
            TimerType::get_timer::<KnobTimer>(TimerType::CRCReceive).await;
        });
        // PSHardReset has the same 30 ms default as SenderResponse and keeps it.
        assert_eq!(STARTED_MS.with(|started| started.borrow().clone()), [100, 30, 1]);
    }
}
