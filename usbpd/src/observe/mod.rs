//! Observation of the protocol layer: every frame received and sent, every missing acknowledgement and every reset.
//!
//! An [`Observer`] given to a policy engine (`Sink::new_observed`, `Source::new_observed`,
//! `DualRolePort::new_observed`) sees the traffic in the order the protocol layer handles it, GoodCRC messages,
//! retries and cable SOPs included. It is meant for a log tap: frames come raw, as the driver moved them, and
//! [`Observation::header`] parses the message header without the rest of the message.

use usbpd_traits::{DriverTxError, Sop};

use crate::protocol_layer::message::header::Header;

/// One thing the protocol layer saw or did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Observation<'a> {
    /// The driver received a frame (message header and data, no CRC), before the protocol layer handled it.
    Received {
        /// The SOP of the frame.
        sop: Sop,
        /// The frame as received.
        frame: &'a [u8],
    },
    /// The driver discarded a received frame, for example for a bad CRC.
    ReceiveDiscarded,
    /// The driver transmitted a frame, or tried to. Each retry and each GoodCRC is a transmission of its own.
    Transmitted {
        /// The SOP the frame went out with.
        sop: Sop,
        /// The frame as transmitted.
        frame: &'a [u8],
        /// The driver's result. A Hard Reset or a detach is also observed on its own.
        result: Result<(), DriverTxError>,
    },
    /// No GoodCRC with the expected MessageID came for the frame transmitted last on `sop` (PD 3.2 Sec. 6.7.2).
    NotAcknowledged {
        /// The SOP of the unacknowledged frame.
        sop: Sop,
        /// The frame goes out again. `false`: the transmission failed, after nRetryCount retries in software or
        /// after the driver's own retries.
        retry: bool,
    },
    /// A Hard Reset was received, while receiving or while transmitting.
    HardResetReceived,
    /// This port sent a Hard Reset.
    HardResetSent,
    /// A Cable Reset was received. The SOP' and SOP'' message IDs are reset.
    CableResetReceived,
    /// The driver reported a detach, while receiving or while transmitting.
    Detached,
}

impl Observation<'_> {
    /// The message header of a received or transmitted frame. `None` for other observations, and for frames too
    /// short for a header.
    pub fn header(&self) -> Option<Header> {
        match self {
            Observation::Received { frame, .. } | Observation::Transmitted { frame, .. } => {
                Header::from_bytes(frame.get(..2)?).ok()
            }
            _ => None,
        }
    }
}

/// Receives the protocol layer's [`Observation`]s.
///
/// `observe` runs inline in the protocol layer, between a received message and its GoodCRC, so it must return within
/// microseconds: copy the observation into a queue or ring, and do the rest elsewhere.
pub trait Observer {
    /// Observe one event.
    fn observe(&mut self, observation: Observation<'_>);
}

/// No observer: every observation is dropped.
impl Observer for () {
    fn observe(&mut self, _observation: Observation<'_>) {}
}

impl<T: Observer + ?Sized> Observer for &mut T {
    fn observe(&mut self, observation: Observation<'_>) {
        (**self).observe(observation);
    }
}
