//! Frames from the partner that are shorter than their headers announce, or hold reserved values.
//!
//! Per PD 3.2 Sec. 5.6.3 a damaged frame is discarded and not acknowledged. The parsers return an error for one,
//! the protocol layer drops it and goes on receiving, and the policy engines keep their state.

use core::future::{Future, pending};
use core::pin::pin;
use core::task::{Context, Waker};
use std::collections::VecDeque;
use std::vec::Vec;

use embassy_futures::yield_now;
use usbpd_traits::{Driver, DriverRxError, DriverTxError, RxFrame, Sop};

use crate::dummy::{DUMMY_CAPABILITIES, DummyDriver, DummyTimer, MAX_DATA_MESSAGE_SIZE};
use crate::protocol_layer::ProtocolLayer;
use crate::protocol_layer::message::extended::extended_control::ExtendedControl;
use crate::protocol_layer::message::extended::{Extended, ExtendedHeader};
use crate::protocol_layer::message::header::{
    ControlMessageType, DataMessageType, Header, MessageType, SpecificationRevision,
};
use crate::protocol_layer::message::{Message, ParseError, Payload};
use crate::sink::policy_engine::Sink;
use crate::source::policy_engine::Source;
use crate::{DataRole, PowerRole};

const EXTENDED_CONTROL: u16 = 16;
const EPR_SOURCE_CAPABILITIES: u16 = 17;

/// Header of a revision 3.x message.
fn header(raw_type: u16, message_id: u8, num_objects: u16, extended: bool) -> [u8; 2] {
    (raw_type | 0b10 << 6 | u16::from(message_id) << 9 | num_objects << 12 | u16::from(extended) << 15).to_le_bytes()
}

/// An extended frame that announces `data_size` bytes of data and holds `data`.
fn extended_frame(raw_type: u16, message_id: u8, chunked: bool, data_size: u16, data: &[u8]) -> Vec<u8> {
    let extended_header = data_size | u16::from(chunked) << 15;
    let mut frame = header(raw_type, message_id, 1, true).to_vec();
    frame.extend(extended_header.to_le_bytes());
    frame.extend(data);
    frame
}

/// Frames that are too short for their headers, with a MessageID that no good frame of the tests uses.
fn damaged_frames() -> Vec<Vec<u8>> {
    let mut frames = vec![
        vec![],
        vec![0x57],
        // An extended header should follow (seen after `Source_Capabilities`).
        vec![0x57, 0x86],
        vec![0x57, 0x86, 0x00],
        // `Request` and `EPR_Mode` without their data object.
        header(2, 7, 1, false).to_vec(),
        header(10, 7, 1, false).to_vec(),
    ];
    for chunked in [false, true] {
        for data_size in 0..2u16 {
            frames.push(extended_frame(
                EXTENDED_CONTROL,
                7,
                chunked,
                data_size,
                &[1, 0][..data_size.into()],
            ));
            // The same, padded to a data object.
            frames.push(extended_frame(EXTENDED_CONTROL, 7, chunked, data_size, &[0, 0]));
        }
    }
    frames
}

fn protocol_layer() -> ProtocolLayer<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer> {
    let template = Header::new_template(DataRole::Dfp, PowerRole::Source, SpecificationRevision::R3_X);
    ProtocolLayer::new(DummyDriver::new(), template, ())
}

#[test]
fn test_header_parsers_check_length() {
    for len in 0..=3 {
        let bytes = &[0x90, 0x90, 0x00][..len];
        assert_eq!(Header::from_bytes(bytes).is_ok(), len == 2, "{len} bytes");
        assert_eq!(ExtendedHeader::from_bytes(bytes).is_ok(), len >= 2, "{len} bytes");
        assert_eq!(ExtendedControl::from_bytes(bytes).is_ok(), len >= 2, "{len} bytes");
    }
}

#[test]
fn test_extended_control_data_sizes() {
    for chunked in [false, true] {
        for data_size in 0..=3u16 {
            let data = &[3, 0, 0][..data_size.into()];
            let parsed = Message::from_bytes(&extended_frame(EXTENDED_CONTROL, 0, chunked, data_size, data));
            if data_size < 2 {
                assert!(
                    matches!(parsed, Err(ParseError::InvalidLength { expected: 2, found }) if found == data.len()),
                    "chunked {chunked}, size {data_size}: {parsed:?}"
                );
            } else {
                assert!(
                    matches!(
                        parsed.unwrap().payload,
                        Some(Payload::Extended(Extended::ExtendedControl(_)))
                    ),
                    "chunked {chunked}, size {data_size}"
                );
            }
        }
    }
}

/// Every header with every length up to one data object, and an extended header of zeros or ones.
#[test]
fn test_parse_every_header_of_short_frames() {
    for raw_header in 0..=u16::MAX {
        for fill in [0x00, 0xFF] {
            let mut frame = [fill; 6];
            frame[..2].copy_from_slice(&raw_header.to_le_bytes());
            for len in 0..=frame.len() {
                let parsed = Message::from_bytes(&frame[..len]);
                assert!(len >= 2 || parsed.is_err(), "{len} bytes of {frame:02x?}");
            }
        }
    }
}

#[cfg(feature = "epr")]
#[test]
fn test_epr_capabilities_limit() {
    for (pdos, accepted) in [(0, true), (11, true), (12, false), (17, false), (64, false)] {
        let data = vec![0; pdos * 4];
        let frame = extended_frame(EPR_SOURCE_CAPABILITIES, 0, false, data.len() as u16, &data);
        assert_eq!(Message::from_bytes(&frame).is_ok(), accepted, "{pdos} PDOs");

        let payload = Message::parse_extended_payload(
            crate::protocol_layer::message::header::ExtendedMessageType::EprSourceCapabilities,
            &data,
        );
        assert_eq!(
            matches!(payload, Extended::EprSourceCapabilities(_)),
            accepted,
            "{pdos} PDOs"
        );
    }
}

#[cfg(feature = "epr")]
#[test]
fn test_epr_mode_reserved_values() {
    use crate::protocol_layer::message::data::Data;
    use crate::protocol_layer::message::data::epr_mode::DataEnterFailed;

    for action in 0..=u8::MAX {
        let mut frame = header(10, 0, 1, false).to_vec();
        frame.extend([0, 0, 0, action]);
        match Message::from_bytes(&frame).unwrap().payload {
            Some(Payload::Data(Data::EprMode(mode))) => assert_eq!(u8::from(mode.action()), action),
            Some(Payload::Data(Data::Unknown)) => assert!(!(1..=5).contains(&action), "action {action}"),
            other => panic!("action {action}: {other:?}"),
        }
    }
    for cause in 6..=u8::MAX {
        assert!(matches!(DataEnterFailed::from(cause), DataEnterFailed::UnknownCause));
    }
}

/// Damaged frames get no GoodCRC, and the next good message is delivered.
#[tokio::test]
async fn test_receive_drops_damaged_frames() {
    for damaged in damaged_frames() {
        let mut protocol_layer = protocol_layer();
        protocol_layer.driver().inject_received_data(&damaged);
        protocol_layer
            .driver()
            .inject_received_data(&extended_frame(EXTENDED_CONTROL, 1, true, 2, &[3, 0]));

        let message = protocol_layer.receive_message().await.unwrap();
        assert_eq!(message.header.message_id(), 1, "after {damaged:02x?}");
        assert!(matches!(
            message.payload,
            Some(Payload::Extended(Extended::ExtendedControl(_)))
        ));

        let good_crc = Message::from_bytes(&protocol_layer.driver().probe_transmitted_data()).unwrap();
        assert_eq!(good_crc.header.message_id(), 1, "GoodCRC for {damaged:02x?}");
        assert!(!protocol_layer.driver().has_transmitted_data());
    }
}

/// A driver that reports a frame longer than the buffer, then a `Get_Source_Cap`.
#[derive(Default)]
struct TooLongFrame {
    received: usize,
    transmitted: Vec<Vec<u8>>,
}

impl Driver for TooLongFrame {
    async fn wait_for_vbus(&mut self) {}

    async fn receive(&mut self, buffer: &mut [u8]) -> Result<RxFrame, DriverRxError> {
        self.received += 1;
        let len = match self.received {
            1 => buffer.len() + 1,
            2 => 2,
            _ => pending().await,
        };
        buffer[..2].copy_from_slice(&header(7, 3, 0, false));
        Ok(RxFrame { sop: Sop::Sop, len })
    }

    async fn transmit(&mut self, _sop: Sop, data: &[u8]) -> Result<(), DriverTxError> {
        self.transmitted.push(data.to_vec());
        Ok(())
    }

    async fn transmit_hard_reset(&mut self) -> Result<(), DriverTxError> {
        Ok(())
    }
}

/// A length beyond the receive buffer is dropped as a damaged frame, without a GoodCRC.
#[tokio::test]
async fn test_receive_drops_frame_longer_than_buffer() {
    let template = Header::new_template(DataRole::Dfp, PowerRole::Source, SpecificationRevision::R3_X);
    let mut layer = ProtocolLayer::<_, DummyTimer>::new(TooLongFrame::default(), template, ());
    let message = layer.receive_message().await.unwrap();
    assert_eq!(message.header.message_id(), 3);
    assert_eq!(layer.driver().received, 2);
    assert_eq!(layer.driver().transmitted, [[0xA1, 0x07]]);
}

/// Per PD 3.2 Sec. 6.12.2.2.1.5, only a GoodCRC or the CRCReceiveTimer ends the wait: no retry, no error.
#[tokio::test]
async fn test_damaged_frame_does_not_end_good_crc_wait() {
    for damaged in damaged_frames() {
        let mut protocol_layer = protocol_layer();
        protocol_layer.driver().inject_received_data(&damaged);
        protocol_layer.driver().inject_received_data(&header(1, 0, 0, false));

        let result = protocol_layer
            .transmit_control_message(ControlMessageType::Accept)
            .await;
        assert!(result.is_ok(), "{result:?} after {damaged:02x?}");

        let sent = Message::from_bytes(&protocol_layer.driver().probe_transmitted_data()).unwrap();
        assert_eq!(
            sent.header.message_type(),
            MessageType::Control(ControlMessageType::Accept)
        );
        assert!(!protocol_layer.driver().has_transmitted_data(), "after {damaged:02x?}");
    }
}

/// Without a GoodCRC, damaged frames do not hold up the retries either.
#[tokio::test]
async fn test_only_damaged_frames_end_in_retries_exceeded() {
    use crate::protocol_layer::ProtocolError;

    let mut protocol_layer = protocol_layer();
    for damaged in damaged_frames() {
        protocol_layer.driver().inject_received_data(&damaged);
    }
    let result = protocol_layer
        .transmit_control_message(ControlMessageType::Accept)
        .await;
    assert!(
        matches!(result, Err(ProtocolError::TransmitRetriesExceeded(_))),
        "{result:?}"
    );
}

/// A chunk shorter than announced, and a chunk of a message above the size limit, start no assembly.
#[cfg(feature = "epr")]
#[tokio::test]
async fn test_receive_drops_damaged_chunks() {
    let mut protocol_layer = protocol_layer();
    for (data_size, chunk) in [(40, &[0; 20][..]), (48, &[0; 26]), (68, &[0; 26])] {
        protocol_layer.driver().inject_received_data(&extended_frame(
            EPR_SOURCE_CAPABILITIES,
            7,
            true,
            data_size,
            chunk,
        ));
    }
    protocol_layer.driver().inject_received_data(&header(7, 1, 0, false));

    assert_eq!(protocol_layer.receive_message().await.unwrap().header.message_id(), 1);
    protocol_layer.driver().probe_transmitted_data(); // GoodCRC of the good message
    assert!(!protocol_layer.driver().has_transmitted_data());
}

/// A damaged frame in place of a Chunk Request does not end the chunked transmission.
#[cfg(feature = "epr")]
#[tokio::test]
async fn test_damaged_frame_does_not_end_chunk_request_wait() {
    use crate::protocol_layer::message::data::source_capabilities::{FixedSupply, PowerDataObject, SourceCapabilities};

    let pdo = PowerDataObject::FixedSupply(FixedSupply::default().with_raw_voltage(100));
    let capabilities = SourceCapabilities(core::iter::repeat_n(pdo, 10).collect());

    for damaged in damaged_frames() {
        let mut protocol_layer = protocol_layer();
        let driver = protocol_layer.driver();
        driver.inject_received_data(&header(1, 0, 0, false));
        driver.inject_received_data(&damaged);
        // Chunk Request (bit 10) for chunk 1 (bits 11 to 14).
        let request = ExtendedHeader::new(0)
            .with_chunked(true)
            .with_request_chunk(true)
            .with_chunk_number(1);
        let mut frame = header(EPR_SOURCE_CAPABILITIES, 1, 1, true).to_vec();
        frame.extend(request.0.to_le_bytes());
        frame.extend([0, 0]);
        driver.inject_received_data(&frame);
        driver.inject_received_data(&header(1, 1, 0, false));

        let result = protocol_layer.transmit_epr_source_capabilities(&capabilities).await;
        assert!(result.is_ok(), "{result:?} after {damaged:02x?}");
    }
}

/// xorshift32, for the same frames in every run.
struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn below(&mut self, limit: u32) -> u32 {
        self.next() % limit
    }

    fn pick<T: Copy>(&mut self, values: &[T]) -> T {
        values[self.below(values.len() as u32) as usize]
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }

    /// A frame of a random kind: mostly well-formed, so that the engines get past the negotiation, then cut or not.
    fn frame(&mut self) -> Vec<u8> {
        let message_id = self.below(8) as u8;
        let mut frame = match self.below(10) {
            // Accept, PS_RDY, and any other control message.
            0 | 1 => header(3, message_id, 0, false).to_vec(),
            2 => header(6, message_id, 0, false).to_vec(),
            3 => header(self.below(32) as u16, message_id, 0, false).to_vec(),
            4 => source_capabilities_frame(message_id),
            5 => request_frame(message_id),
            // EPR_Mode, mostly with a defined action.
            6 => {
                let mut frame = header(10, message_id, 1, false).to_vec();
                frame.extend([0, 0, self.below(10) as u8, self.below(8) as u8]);
                frame
            }
            // An extended message or chunk with a random data size.
            7 | 8 => {
                let raw_type = self.pick(&[EXTENDED_CONTROL, EPR_SOURCE_CAPABILITIES, 1, 4, 30]);
                let data_size = self.pick(&[0, 1, 2, 3, 4, 26, 28, 44, 52, 68, 260, 511]);
                let chunk_number = self.below(4) as usize;
                let len = usize::from(data_size).saturating_sub(chunk_number * 26).min(26);
                let mut data = self.bytes(len);
                if raw_type == EXTENDED_CONTROL && len >= 2 {
                    data[0] = self.below(6) as u8;
                }
                let mut frame = extended_frame(raw_type, message_id, self.below(4) != 0, data_size, &data);
                frame[3] |= (chunk_number as u8) << 3 | u8::from(self.below(8) == 0) << 2;
                frame
            }
            // Noise, or a data message of noise.
            _ => {
                let num_objects = self.below(8) as u16;
                let mut frame = header(self.below(32) as u16, message_id, num_objects, false).to_vec();
                frame.extend(self.bytes(usize::from(num_objects) * 4));
                if self.below(4) == 0 { self.bytes(30) } else { frame }
            }
        };
        if self.below(6) == 0 {
            frame.truncate(self.below(7) as usize);
        }
        frame
    }
}

/// A control message.
fn header_frame(raw_type: u16, message_id: u8) -> Vec<u8> {
    header(raw_type, message_id, 0, false).to_vec()
}

/// `EPR_Mode` with an action and no data.
fn epr_mode_frame(message_id: u8, action: u8) -> Vec<u8> {
    let mut frame = header(10, message_id, 1, false).to_vec();
    frame.extend([0, 0, 0, action]);
    frame
}

/// Source_Capabilities, with the EPR capable bit in the first PDO.
fn source_capabilities_frame(message_id: u8) -> Vec<u8> {
    let mut frame = header(1, message_id, 7, false).to_vec();
    frame.extend(&DUMMY_CAPABILITIES[2..]);
    frame[4] |= 0x80;
    frame
}

/// Request for the first PDO, with the EPR capable bit.
fn request_frame(message_id: u8) -> Vec<u8> {
    let mut frame = header(2, message_id, 1, false).to_vec();
    frame.extend((1u32 << 28 | 1 << 22 | 10 << 10 | 10).to_le_bytes());
    frame
}

/// Answers most transmissions with their GoodCRC and the reply that takes the engine further, so that a run gets
/// past the negotiation, and sends random frames in between.
struct RandomPartner<'a> {
    random: Random,
    frames_left: u32,
    unacknowledged: Option<u8>,
    /// Good frames still to send, by the MessageID they get.
    replies: VecDeque<fn(u8) -> Vec<u8>>,
    message_id: u8,
    /// Whether the partner is the source, and offers capabilities first.
    is_source: bool,
    transcript: &'a mut Vec<Vec<u8>>,
}

impl RandomPartner<'_> {
    fn start_over(&mut self) {
        self.replies.clear();
        if self.is_source {
            self.replies.push_back(source_capabilities_frame);
        }
    }
}

impl Driver for RandomPartner<'_> {
    async fn wait_for_vbus(&mut self) {}

    async fn receive(&mut self, buffer: &mut [u8]) -> Result<RxFrame, DriverRxError> {
        if self.frames_left == 0 {
            pending::<()>().await;
        }
        // A pause, in which an event of the device policy manager gets its turn.
        if self.random.below(4) == 0 {
            yield_now().await;
        }
        self.frames_left -= 1;

        let frame = match self.unacknowledged.take() {
            Some(message_id) if self.random.below(8) != 0 => header(1, message_id, 0, false).to_vec(),
            _ if self.random.below(4) != 0 && !self.replies.is_empty() => {
                self.message_id = (self.message_id + 1) % 8;
                self.replies.pop_front().unwrap()(self.message_id)
            }
            _ => self.random.frame(),
        };
        buffer[..frame.len()].copy_from_slice(&frame);
        let len = frame.len();
        self.transcript.push(frame);
        Ok(RxFrame { sop: Sop::Sop, len })
    }

    async fn transmit(&mut self, _sop: Sop, data: &[u8]) -> Result<(), DriverTxError> {
        let header = Header(u16::from_le_bytes([data[0], data[1]]));
        if header.message_type() != MessageType::Control(ControlMessageType::GoodCRC) {
            self.unacknowledged = Some(header.message_id());
        }
        let accept = |id| header_frame(3, id);
        let ps_rdy = |id| header_frame(6, id);
        match header.message_type() {
            MessageType::Data(DataMessageType::Request | DataMessageType::EprRequest) => {
                self.replies = [accept as fn(u8) -> _, ps_rdy].into();
            }
            MessageType::Data(DataMessageType::SourceCapabilities) => {
                // Per PD 3.2 Tab. 6.50, action 1 is Enter.
                self.replies = [request_frame as fn(u8) -> _, |id| epr_mode_frame(id, 1)].into();
            }
            // The answers to Enter: Enter Acknowledged, Enter Succeeded, and the capabilities.
            MessageType::Data(DataMessageType::EprMode) if self.is_source => {
                self.replies = [
                    (|id| epr_mode_frame(id, 2)) as fn(u8) -> _,
                    |id| epr_mode_frame(id, 3),
                    |id| extended_frame(EPR_SOURCE_CAPABILITIES, id, true, 24, &DUMMY_CAPABILITIES[2..26]),
                ]
                .into();
            }
            MessageType::Control(ControlMessageType::SoftReset) => {
                self.start_over();
                self.replies.push_front(accept);
            }
            _ => {}
        }
        Ok(())
    }

    async fn transmit_hard_reset(&mut self) -> Result<(), DriverTxError> {
        self.start_over();
        Ok(())
    }
}

/// Run an engine against many partners, which are sources or sinks. A panic names the frames that led to it.
fn run_against_random_partners(is_source: bool, run: impl Fn(RandomPartner<'_>, &mut Context<'_>)) {
    const PARTNERS: u32 = 10_000;
    const FRAMES: u32 = 60;

    for seed in 1..=PARTNERS {
        let mut transcript = Vec::new();
        let mut partner = RandomPartner {
            random: Random(seed.wrapping_mul(0x9E37_79B9)),
            frames_left: FRAMES,
            unacknowledged: None,
            replies: VecDeque::new(),
            message_id: 0,
            is_source,
            transcript: &mut transcript,
        };
        partner.start_over();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(partner, &mut Context::from_waker(Waker::noop()));
        }));
        assert!(result.is_ok(), "partner {seed} sent {transcript:02x?}");
    }
}

/// Poll until the engine returns, with a limit: it waits forever once the partner is silent.
fn poll_some(future: impl Future, context: &mut Context<'_>) {
    let mut future = pin!(future);
    for _ in 0..400 {
        if future.as_mut().poll(context).is_ready() {
            break;
        }
    }
}

#[test]
fn test_source_survives_random_partners() {
    run_against_random_partners(false, |partner, context| {
        let mut source = Source::<_, DummyTimer, _>::new(partner, RandomRunSource, false);
        poll_some(source.run(), context);
    });
}

#[test]
fn test_sink_survives_random_partners() {
    run_against_random_partners(true, |partner, context| {
        let mut sink = Sink::<_, DummyTimer, _>::new(partner, RandomRunSink::default());
        poll_some(sink.run(), context);
    });
}

/// Accepts requests for its PDOs and, with `epr`, the entry into EPR mode.
struct RandomRunSource;

mod random_run_source {
    use super::RandomRunSource;
    use crate::protocol_layer::message::data::request::PowerSource;
    use crate::protocol_layer::message::data::source_capabilities::SourceCapabilities;
    use crate::source::device_policy_manager::{
        CapabilityResponse, DevicePolicyManager, DrpDevicePolicyManager, SourceDpm,
    };
    use crate::vdm::VdmDevicePolicyManager;

    impl DevicePolicyManager for RandomRunSource {
        fn source_capabilities(&mut self) -> SourceCapabilities {
            SourceCapabilities(crate::dummy::get_dummy_source_capabilities().into_iter().collect())
        }

        async fn evaluate_request(&mut self, request: &PowerSource) -> CapabilityResponse {
            match request.object_position() {
                1..=10 => CapabilityResponse::Accept,
                _ => CapabilityResponse::Reject,
            }
        }
    }

    #[cfg(feature = "epr")]
    impl crate::source::device_policy_manager::EprDevicePolicyManager for RandomRunSource {
        fn epr_capable(&mut self) -> bool {
            true
        }

        fn epr_cable_good(&mut self) -> bool {
            true
        }
    }

    impl DrpDevicePolicyManager for RandomRunSource {}
    impl VdmDevicePolicyManager for RandomRunSource {}
    impl SourceDpm for RandomRunSource {}
}

/// Requests 5 V and, with `epr`, enters EPR mode once.
#[derive(Default)]
struct RandomRunSink {
    #[cfg(feature = "epr")]
    epr_requested: bool,
}

mod random_run_sink {
    use super::RandomRunSink;
    #[cfg(feature = "epr")]
    use crate::protocol_layer::message::data::source_capabilities::SourceCapabilities;
    use crate::sink::device_policy_manager::{DevicePolicyManager, DrpDevicePolicyManager, SinkDpm};
    use crate::vdm::VdmDevicePolicyManager;

    impl DevicePolicyManager for RandomRunSink {
        #[cfg(feature = "epr")]
        async fn get_event(&mut self, _capabilities: &SourceCapabilities) -> crate::sink::device_policy_manager::Event {
            use uom::si::power::watt;

            if core::mem::replace(&mut self.epr_requested, true) {
                core::future::pending::<()>().await;
            }
            crate::sink::device_policy_manager::Event::EnterEprMode(crate::units::Power::new::<watt>(140))
        }
    }

    #[cfg(feature = "epr")]
    impl crate::sink::device_policy_manager::EprDevicePolicyManager for RandomRunSink {}
    impl DrpDevicePolicyManager for RandomRunSink {}
    impl VdmDevicePolicyManager for RandomRunSink {}
    impl SinkDpm for RandomRunSink {}
}
