//! Definitions and implementations of data messages.
//!
//! Per PD 3.2 Sec. 6.4.
use core::mem::size_of;

use heapless::VecView;

use crate::protocol_layer::message::header::DataMessageType;
use crate::protocol_layer::message::{Payload, write};

/// Size of a Power Data Object in bytes.
const PDO_SIZE: usize = size_of::<u32>();

pub mod source_capabilities;

pub mod sink_capabilities;

#[cfg(feature = "epr")]
pub mod epr_mode;

// FIXME: add documentation
#[allow(missing_docs)]
pub mod vendor_defined;

// FIXME: add documentation
#[allow(missing_docs)]
pub mod request;

/// Determine the kind of PDO.
pub trait PdoKind {
    /// Determine the kind of PDO at a given object position.
    fn at_object_position(&self, position: u8) -> Option<source_capabilities::Kind>;
}

impl PdoKind for () {
    fn at_object_position(&self, _position: u8) -> Option<source_capabilities::Kind> {
        None
    }
}

/// Data message payload types, per PD 3.2 Sec. 6.4.
#[derive(Debug, Clone)]
#[non_exhaustive]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[allow(unused)]
// TODO: Add missing types per PD 3.2 Sec. 6.4 and Tab. 6.6.
pub enum Data {
    /// Source capabilities.
    SourceCapabilities(source_capabilities::SourceCapabilities),
    /// Sink capabilities.
    SinkCapabilities(sink_capabilities::SinkCapabilities),
    /// Request for a power level from the source.
    Request(request::PowerSource),
    /// Used to enter, acknowledge or exit EPR mode.
    #[cfg(feature = "epr")]
    EprMode(epr_mode::EprModeDataObject),
    /// Vendor defined messages (VDM), per PD 3.2 Sec. 6.4.4.
    ///
    /// The policy engines forward them to the device policy manager (see [`crate::vdm`]).
    VendorDefined(vendor_defined::VendorDefined),
    /// Unknown data type.
    Unknown,
}

impl Data {
    /// Parse a data message.
    pub fn parse_message<P: PdoKind>(
        mut message: super::Message,
        message_type: DataMessageType,
        payload: &[u8],
        state: &P,
    ) -> Result<super::Message, super::ParseError> {
        message.payload = Some(Payload::Data(match message_type {
            DataMessageType::SourceCapabilities => Data::SourceCapabilities(source_capabilities::SourceCapabilities(
                payload
                    .as_chunks::<PDO_SIZE>()
                    .0
                    .iter()
                    .take(message.header.num_objects())
                    .map(|pdo| source_capabilities::parse_raw_pdo(u32::from_le_bytes(*pdo)))
                    .collect(),
            )),
            DataMessageType::Request => {
                if let Ok(raw) = <[u8; PDO_SIZE]>::try_from(payload) {
                    let raw = request::RawDataObject(u32::from_le_bytes(raw));
                    if let Some(t) = state.at_object_position(raw.object_position()) {
                        Data::Request(match t {
                            source_capabilities::Kind::FixedSupply | source_capabilities::Kind::VariableSupply => {
                                request::PowerSource::FixedVariableSupply(request::FixedVariableSupply(raw.0))
                            }
                            source_capabilities::Kind::Battery => {
                                request::PowerSource::Battery(request::Battery(raw.0))
                            }
                            source_capabilities::Kind::Pps => request::PowerSource::Pps(request::Pps(raw.0)),
                            source_capabilities::Kind::Avs => request::PowerSource::Avs(request::Avs(raw.0)),
                        })
                    } else {
                        Data::Request(request::PowerSource::Unknown(raw))
                    }
                } else {
                    Data::Unknown
                }
            }
            #[cfg(feature = "epr")]
            DataMessageType::EprRequest => {
                let num_objects = message.header.num_objects();
                trace!("EprRequest: num_objects={}, len={}", num_objects, payload.len());
                // Per PD 3.2 Sec. 6.4.9, EPR_Request always has 2 data objects
                if num_objects == 2
                    && let [rdo, raw_pdo, ..] = payload.as_chunks::<PDO_SIZE>().0
                {
                    let rdo = u32::from_le_bytes(*rdo);
                    let raw_pdo = u32::from_le_bytes(*raw_pdo);
                    trace!("EprRequest: rdo=0x{:08X}, pdo=0x{:08X}", rdo, raw_pdo);

                    // Parse the PDO (second object) using the standard PDO parser
                    let pdo = source_capabilities::parse_raw_pdo(raw_pdo);

                    Data::Request(request::PowerSource::EprRequest(request::EprRequestDataObject {
                        rdo,
                        pdo,
                    }))
                } else {
                    warn!("Invalid EPR_Request: expected 2 data objects, got {}", num_objects);
                    Data::Unknown
                }
            }
            #[cfg(feature = "epr")]
            DataMessageType::EprMode => match <[u8; PDO_SIZE]>::try_from(payload).map(u32::from_le_bytes) {
                Ok(raw) if epr_mode::Action::is_defined((raw >> 24) as u8) => {
                    Data::EprMode(epr_mode::EprModeDataObject(raw))
                }
                _ => Data::Unknown,
            },
            DataMessageType::VendorDefined => {
                match vendor_defined::VendorDefined::parse(payload, message.header.num_objects()) {
                    Some(vdm) => {
                        trace!("VDM RX: {:?}", vdm);
                        Data::VendorDefined(vdm)
                    }
                    None => Data::Unknown,
                }
            }
            _ => {
                warn!("Unhandled message type");
                Data::Unknown
            }
        }));

        Ok(message)
    }

    /// Serialize message data to a slice, returning the number of written bytes.
    ///
    /// # Panics
    ///
    /// If `payload` is too short.
    pub fn to_bytes(&self, payload: &mut [u8]) -> usize {
        write::to_slice(payload, |frame| self.write(frame))
    }

    /// Append the message data to a frame.
    pub(crate) fn write(&self, frame: &mut VecView<u8>) {
        match self {
            Self::Unknown => {}
            Self::SourceCapabilities(caps) => caps.write(frame),
            Self::SinkCapabilities(caps) => caps.write(frame),
            Self::Request(
                request::PowerSource::FixedVariableSupply(request::FixedVariableSupply(raw))
                | request::PowerSource::Pps(request::Pps(raw))
                | request::PowerSource::Avs(request::Avs(raw)),
            ) => write::put(frame, &raw.to_le_bytes()),
            #[cfg(feature = "epr")]
            Self::Request(request::PowerSource::EprRequest(epr)) => request::epr::write(epr, frame),
            Self::Request(_) => unimplemented!(),
            #[cfg(feature = "epr")]
            Self::EprMode(epr_mode::EprModeDataObject(raw)) => write::put(frame, &raw.to_le_bytes()),
            Self::VendorDefined(vdm) => vdm.write(frame),
        }
    }
}
