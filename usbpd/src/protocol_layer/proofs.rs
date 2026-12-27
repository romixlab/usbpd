//! Kani proofs: no received frame makes the message parser panic.
//!
//! `just prove` runs them. A frame is any content of any length up to [`MAX_MESSAGE_SIZE`], the size of the receive
//! buffer. The proofs do not cover the async code of the protocol layer and of the policy engines.

use core::future::{Future, pending};

use usbpd_traits::{Driver, DriverRxError, DriverTxError, RxFrame, Sop};

use super::message::data::request::{self, CurrentRequest, PowerSource, VoltageRequest};
use super::message::data::source_capabilities::{self, Augmented, PowerDataObject, SourceCapabilities};
use super::message::data::{Data, PdoKind, sink_capabilities, vendor_defined as vdm};
use super::message::extended::extended_control::ExtendedControl;
use super::message::extended::{Extended, ExtendedHeader};
use super::message::header::{ExtendedMessageType, Header};
use super::message::{Message, Payload};
use super::{MAX_MESSAGE_SIZE, ProtocolLayer};
use crate::timers::Timer;

/// Only names the types of [`ProtocolLayer`]; nothing calls it.
struct NoDriver;

impl Driver for NoDriver {
    fn wait_for_vbus(&mut self) -> impl Future<Output = ()> {
        pending()
    }

    fn receive(&mut self, _buffer: &mut [u8]) -> impl Future<Output = Result<RxFrame, DriverRxError>> {
        pending()
    }

    fn transmit(&mut self, _sop: Sop, _data: &[u8]) -> impl Future<Output = Result<(), DriverTxError>> {
        pending()
    }

    fn transmit_hard_reset(&mut self) -> impl Future<Output = Result<(), DriverTxError>> {
        pending()
    }
}

/// Only names the types of [`ProtocolLayer`]; nothing calls it.
struct NoTimer;

impl Timer for NoTimer {
    fn after_millis(_milliseconds: u64) -> impl Future<Output = ()> {
        pending()
    }
}

/// Any content of any length up to `N`.
fn any_frame<const N: usize>(buffer: &[u8; N]) -> &[u8] {
    let len = kani::any();
    kani::assume(len <= N);
    &buffer[..len]
}

/// Read every value of a source PDO.
fn read_pdo(pdo: &PowerDataObject) {
    let _ = (pdo.to_raw(), pdo.is_zero_padding());
    match pdo {
        PowerDataObject::FixedSupply(p) => {
            let _ = (p.voltage(), p.max_current(), p.peak_current());
        }
        PowerDataObject::Battery(p) => {
            let _ = (p.max_voltage(), p.min_voltage(), p.max_power());
        }
        PowerDataObject::VariableSupply(p) => {
            let _ = (p.max_voltage(), p.min_voltage(), p.max_current());
        }
        PowerDataObject::Augmented(Augmented::Spr(p)) => {
            let _ = (p.max_voltage(), p.min_voltage(), p.max_current());
        }
        #[cfg(feature = "epr")]
        PowerDataObject::Augmented(Augmented::Epr(p)) => {
            let _ = (p.max_voltage(), p.min_voltage(), p.pd_power());
        }
        PowerDataObject::Augmented(Augmented::Unknown(_)) | PowerDataObject::Unknown(_) => {}
    }
}

#[kani::proof]
fn header() {
    let buffer: [u8; MAX_MESSAGE_SIZE] = kani::any();
    if let Ok(header) = Header::from_bytes(any_frame(&buffer)) {
        let _ = (header.message_type(), header.num_objects(), header.message_id());
        let _ = (header.port_power_role(), header.port_data_role());
        assert!(header.spec_revision().is_ok(), "checked while parsing");
    }
}

#[kani::proof]
fn extended_header() {
    let buffer: [u8; MAX_MESSAGE_SIZE] = kani::any();
    let _ = ExtendedHeader::from_bytes(any_frame(&buffer));
}

#[kani::proof]
fn extended_control() {
    let buffer: [u8; MAX_MESSAGE_SIZE] = kani::any();
    let _ = ExtendedControl::from_bytes(any_frame(&buffer));
    let _ = ExtendedControl(kani::any()).try_message_type();
}

/// The longest loop reads the 11 PDOs of `EPR_Source_Capabilities`; without `epr`, 7 data objects.
#[kani::proof]
#[kani::unwind(13)]
fn message() {
    let buffer: [u8; MAX_MESSAGE_SIZE] = kani::any();
    let Ok(message) = Message::from_bytes(any_frame(&buffer)) else {
        return;
    };
    match message.payload {
        Some(Payload::Data(Data::SourceCapabilities(capabilities))) => {
            kani::cover!(capabilities.pdos().len() == 7, "Source_Capabilities with 7 PDOs");
        }
        Some(Payload::Data(Data::VendorDefined(vdm))) => {
            kani::cover!(vdm.vdos.len() == vdm::MAX_VDOS, "VDM with 6 VDOs");
        }
        #[cfg(feature = "epr")]
        Some(Payload::Extended(Extended::EprSourceCapabilities(pdos))) => {
            kani::cover!(pdos.len() == 11, "EPR_Source_Capabilities with 11 PDOs");
        }
        Some(Payload::Data(Data::Request(request))) => {
            let _ = request.object_position();
        }
        #[cfg(feature = "epr")]
        Some(Payload::Data(Data::EprMode(mode))) => {
            let _ = mode.action();
            let _ = super::message::data::epr_mode::DataEnterFailed::from(mode.data());
        }
        Some(Payload::Extended(Extended::ExtendedControl(control))) => {
            let _ = control.try_message_type();
        }
        _ => {}
    }
}

#[kani::proof]
#[kani::unwind(13)]
fn extended_payload() {
    let buffer: [u8; MAX_MESSAGE_SIZE] = kani::any();
    let message_type = ExtendedMessageType::from(kani::any::<u8>());
    let _ = Message::parse_extended_payload(message_type, any_frame(&buffer));
}

#[kani::proof]
fn extended_chunk() {
    let buffer: [u8; MAX_MESSAGE_SIZE] = kani::any();
    let _ = Message::parse_extended_chunk(any_frame(&buffer));
}

/// A chunk that passes holds the data its header announces.
#[kani::proof]
fn chunk_check() {
    let buffer: [u8; MAX_MESSAGE_SIZE] = kani::any();
    let message_type = ExtendedMessageType::from(kani::any::<u8>());
    let _ =
        ProtocolLayer::<NoDriver, NoTimer>::check_chunk(message_type, ExtendedHeader(kani::any()), any_frame(&buffer));
}

#[kani::proof]
fn source_pdo() {
    read_pdo(&source_capabilities::parse_raw_pdo(kani::any()));
}

#[kani::proof]
fn sink_pdo() {
    let p = sink_capabilities::FixedSupply(kani::any());
    let _ = (p.voltage(), p.operational_current(), p.fast_role_swap());
    let p = sink_capabilities::Battery(kani::any());
    let _ = (p.max_voltage(), p.min_voltage(), p.operational_power());
    let p = sink_capabilities::VariableSupply(kani::any());
    let _ = (p.max_voltage(), p.min_voltage(), p.operational_current());
}

#[kani::proof]
fn request_objects() {
    let p = request::FixedVariableSupply(kani::any());
    let _ = (p.object_position(), p.operating_current(), p.max_operating_current());
    let p = request::Battery(kani::any());
    let _ = (p.object_position(), p.operating_power(), p.max_operating_power());
    let p = request::Pps(kani::any());
    let _ = (p.object_position(), p.output_voltage(), p.operating_current());
    let p = request::Avs(kani::any());
    let _ = (p.object_position(), p.output_voltage(), p.operating_current());
}

#[kani::proof]
fn vdm_objects() {
    if let vdm::VdmHeader::Structured(header) = vdm::VdmHeader::from(kani::any::<u32>()) {
        let _ = (header.command(), header.command_type(), header.object_position());
        let _ = vdm::VdmVersionMajor::from(header.vdm_version_major());
        let _ = vdm::VdmVersionMinor::from(header.vdm_version_minor());
    }
    let id = vdm::VdmIdentityHeader(kani::any());
    let _ = (id.product_type_ufp(), id.product_type_dfp(), id.connector_type());
}

/// Capabilities as received: up to 11 PDOs with `epr` and up to 7 without.
fn any_capabilities() -> SourceCapabilities {
    const PDOS_MAX: usize = if cfg!(feature = "epr") { 11 } else { 7 };
    let raw: [u32; PDOS_MAX] = kani::any();
    let len = kani::any();
    kani::assume(len <= PDOS_MAX);
    SourceCapabilities::new_with_pdos(
        raw.iter()
            .take(len)
            .map(|raw| source_capabilities::parse_raw_pdo(*raw))
            .collect(),
    )
}

#[kani::proof]
#[kani::unwind(13)]
fn capabilities() {
    let capabilities = any_capabilities();
    let _ = capabilities.at_object_position(kani::any());
    let _ = capabilities.spr_pdos().count();
    let _ = (capabilities.dual_role_power(), capabilities.dual_role_data());
    #[cfg(feature = "epr")]
    let _ = (
        capabilities.epr_mode_capable(),
        capabilities.epr_pdos().count(),
        capabilities.has_epr_pdo_in_spr_positions(),
    );
}

/// The default request of the sink's device policy manager unwraps a request for 5 V.
#[kani::proof]
#[kani::unwind(13)]
fn default_request() {
    let capabilities = any_capabilities();
    let request = PowerSource::new_fixed(CurrentRequest::Highest, VoltageRequest::Safe5V, &capabilities);
    assert!(
        request.is_ok() == capabilities.vsafe_5v().is_some(),
        "the engine only asks for a request with the 5 V PDO first"
    );
}
