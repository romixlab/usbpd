//! The bytes of every kind of frame the library writes, against fixed expected bytes.

use std::vec::Vec;

use usbpd_traits::Sop;

use super::ProtocolLayer;
use super::message::data::request::{Avs, FixedVariableSupply, PowerSource, Pps};
use super::message::data::sink_capabilities::{self, SinkCapabilities, SinkPowerDataObject};
use super::message::data::source_capabilities::{FixedSupply, PowerDataObject, SourceCapabilities};
use super::message::data::vendor_defined::{self as vdm, VdmHeader, VendorDataObject, VendorDefined};
use super::message::data::{Data, request};
use super::message::extended::extended_control::{ExtendedControl, ExtendedControlMessageType};
use super::message::extended::{Extended, ExtendedHeader};
use super::message::header::{ControlMessageType, DataMessageType, ExtendedMessageType, Header, SpecificationRevision};
use super::message::{Message, Payload};
use crate::counters::{Counter, CounterType};
use crate::dummy::{DUMMY_CAPABILITIES, DummyDriver, DummyTimer, MAX_DATA_MESSAGE_SIZE, get_dummy_source_capabilities};
use crate::{DataRole, PowerRole};

type TestLayer = ProtocolLayer<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer>;

fn source() -> TestLayer {
    let template = Header::new_template(DataRole::Dfp, PowerRole::Source, SpecificationRevision::R3_X);
    ProtocolLayer::new(DummyDriver::new(), template, ())
}

fn sink() -> TestLayer {
    let template = Header::new_template(DataRole::Ufp, PowerRole::Sink, SpecificationRevision::R3_X);
    ProtocolLayer::new(DummyDriver::new(), template, ())
}

/// `GoodCRC` of a partner that is a sink and UFP.
fn good_crc(message_id: u8) -> [u8; 2] {
    [0x81, message_id << 1]
}

/// Chunk Request of a partner that is a sink and UFP.
fn chunk_request(message_type: u8, message_id: u8, chunk_number: u8) -> [u8; 6] {
    [
        0x80 | message_type,
        0x90 | message_id << 1,
        0x00,
        0x84 | chunk_number << 3,
        0,
        0,
    ]
}

/// Check that `expected` are all frames sent.
#[track_caller]
fn assert_sent(layer: &mut TestLayer, expected: &[(Sop, &[u8])]) {
    for (sop, frame) in expected {
        let sent = layer.driver().probe_transmitted_sop_data();
        assert_eq!((sent.0, &sent.1[..]), (*sop, *frame));
    }
    assert!(!layer.driver().has_transmitted_data());
}

/// Transmit a message that fits one frame, with MessageID 0, and check the frame.
async fn check_transmit(mut layer: TestLayer, message: Message, expected: &[u8]) {
    let sop = message.sop;
    layer.driver().inject_received_sop_data(sop, &good_crc(0));
    layer.transmit(message).await.unwrap();
    assert_sent(&mut layer, &[(sop, expected)]);
}

/// A data message, with a header as the protocol layer builds it.
fn data_message(layer: &TestLayer, message_type: DataMessageType, num_objects: u8, data: Data) -> Message {
    let header = Header::new_data(*layer.header(), layer.tx_counter(), message_type, num_objects);
    Message::new_with_data(header, data)
}

fn extended_message(layer: &TestLayer, message_type: ExtendedMessageType, payload: Extended) -> Message {
    let mut message = Message::new(Header::new_extended(
        *layer.header(),
        layer.tx_counter(),
        message_type,
        0,
    ));
    message.payload = Some(Payload::Extended(payload));
    message
}

#[tokio::test]
async fn test_control_messages() {
    let mut layer = source();
    layer.driver().inject_received_data(&good_crc(0));
    layer.driver().inject_received_data(&good_crc(1));
    layer
        .transmit_control_message(ControlMessageType::GetSourceCap)
        .await
        .unwrap();
    layer
        .transmit_control_message(ControlMessageType::Accept)
        .await
        .unwrap();
    assert_sent(&mut layer, &[(Sop::Sop, &[0xA7, 0x01]), (Sop::Sop, &[0xA3, 0x03])]);
}

/// `GoodCRC` on the SOP, with the MessageID and the revision of the message it acknowledges.
#[tokio::test]
async fn test_good_crc() {
    // `Get_Sink_Cap`, revision 3.x and MessageID 5, then revision 2.0 and MessageID 7.
    for (received, sop, expected) in [
        ([0x88, 0x0A], Sop::Sop, [0xA1, 0x0B]),
        ([0x48, 0x0E], Sop::Sop, [0x61, 0x0F]),
        ([0x88, 0x0A], Sop::SopPrime, [0x81, 0x0A]),
    ] {
        let mut layer = source();
        layer.driver().inject_received_sop_data(sop, &received);
        layer.receive_message().await.unwrap();
        assert_sent(&mut layer, &[(sop, &expected)]);
    }
}

#[tokio::test]
async fn test_source_capabilities() {
    let mut layer = source();
    layer.driver().inject_received_data(&good_crc(0));
    layer.driver().inject_received_data(&good_crc(1));
    // Seven PDOs, fixed and PPS: the fixture has the header of a source with MessageID 0.
    let seven = SourceCapabilities(get_dummy_source_capabilities().into_iter().collect());
    layer.transmit_source_capabilities(&seven).await.unwrap();
    let one = SourceCapabilities(
        [PowerDataObject::FixedSupply(FixedSupply(0x0801_912C))]
            .into_iter()
            .collect(),
    );
    layer.transmit_source_capabilities(&one).await.unwrap();
    assert_sent(
        &mut layer,
        &[
            (Sop::Sop, &DUMMY_CAPABILITIES),
            (Sop::Sop, &[0xA1, 0x13, 0x2C, 0x91, 0x01, 0x08]),
        ],
    );
}

#[tokio::test]
async fn test_sink_capabilities() {
    let mut layer = sink();
    layer.driver().inject_received_data(&good_crc(0));
    let capabilities = SinkCapabilities(
        [
            SinkPowerDataObject::FixedSupply(sink_capabilities::FixedSupply(0x0001_912C)),
            SinkPowerDataObject::Battery(sink_capabilities::Battery(0x5A6B_7C8D)),
            SinkPowerDataObject::VariableSupply(sink_capabilities::VariableSupply(0x9102_0304)),
        ]
        .into_iter()
        .collect(),
    );
    layer.transmit_sink_capabilities(capabilities).await.unwrap();
    #[rustfmt::skip]
    let expected = [
        0x84, 0x30,
        0x2C, 0x91, 0x01, 0x00,
        0x8D, 0x7C, 0x6B, 0x5A,
        0x04, 0x03, 0x02, 0x91,
    ];
    assert_sent(&mut layer, &[(Sop::Sop, &expected)]);
}

#[tokio::test]
async fn test_requests() {
    for (request, expected) in [
        (
            PowerSource::FixedVariableSupply(FixedVariableSupply(0x1304_B12C)),
            [0x82, 0x10, 0x2C, 0xB1, 0x04, 0x13],
        ),
        (PowerSource::Pps(Pps(0x5102_1C3C)), [0x82, 0x10, 0x3C, 0x1C, 0x02, 0x51]),
        (PowerSource::Avs(Avs(0x9103_843C)), [0x82, 0x10, 0x3C, 0x84, 0x03, 0x91]),
    ] {
        let layer = sink();
        let message = data_message(
            &layer,
            request.message_type(),
            request.num_objects(),
            Data::Request(request),
        );
        check_transmit(layer, message, &expected).await;
    }
}

#[cfg(feature = "epr")]
#[tokio::test]
async fn test_epr_data_messages() {
    use super::message::data::epr_mode::Action;
    use super::message::data::source_capabilities::{Augmented, EprAdjustableVoltageSupply};

    let layer = sink();
    let request = PowerSource::EprRequest(request::EprRequestDataObject {
        rdo: 0x8103_A064,
        pdo: PowerDataObject::Augmented(Augmented::Epr(EprAdjustableVoltageSupply(0xD230_96F0))),
    });
    let message = data_message(
        &layer,
        request.message_type(),
        request.num_objects(),
        Data::Request(request),
    );
    let expected = [0x89, 0x20, 0x64, 0xA0, 0x03, 0x81, 0xF0, 0x96, 0x30, 0xD2];
    check_transmit(layer, message, &expected).await;

    let mut layer = sink();
    layer.driver().inject_received_data(&good_crc(0));
    layer.transmit_epr_mode(Action::Enter, 140).await.unwrap();
    assert_sent(&mut layer, &[(Sop::Sop, &[0x8A, 0x10, 0x00, 0x00, 0x8C, 0x01])]);
}

/// A structured VDM to the partner, and an unstructured one with the most VDOs to a cable plug, whose header has
/// neither role bit.
#[tokio::test]
async fn test_vendor_defined() {
    let mut layer = source();
    layer.driver().inject_received_data(&good_crc(0));
    layer.driver().inject_received_sop_data(Sop::SopPrime, &good_crc(0));
    let discover = VendorDefined::new(VdmHeader::from(0xFF00_A001), &[]);
    layer.transmit_vdm(Sop::Sop, discover).await.unwrap();
    let vdos = [
        0x0102_0304,
        0x1112_1314,
        0x2122_2324,
        0x3132_3334,
        0x4142_4344,
        0x5152_5354,
    ];
    let unstructured = VendorDefined::new(VdmHeader::from(0x1234_5678), &vdos);
    layer.transmit_vdm(Sop::SopPrime, unstructured).await.unwrap();
    #[rustfmt::skip]
    let expected = [
        0x8F, 0x70,
        0x78, 0x56, 0x34, 0x12,
        0x04, 0x03, 0x02, 0x01,
        0x14, 0x13, 0x12, 0x11,
        0x24, 0x23, 0x22, 0x21,
        0x34, 0x33, 0x32, 0x31,
        0x44, 0x43, 0x42, 0x41,
        0x54, 0x53, 0x52, 0x51,
    ];
    assert_sent(
        &mut layer,
        &[
            (Sop::Sop, &[0xAF, 0x11, 0x01, 0xA0, 0x00, 0xFF]),
            (Sop::SopPrime, &expected),
        ],
    );
}

#[tokio::test]
async fn test_extended_control() {
    let layer = source();
    let control = ExtendedControl::default().with_message_type(ExtendedControlMessageType::EprKeepAliveAck);
    let message = extended_message(
        &layer,
        ExtendedMessageType::ExtendedControl,
        Extended::ExtendedControl(control),
    );
    check_transmit(layer, message, &[0xB0, 0x91, 0x02, 0x80, 0x04, 0x00]).await;
}

/// Padded to a whole data object, per PD 3.2 Sec. 6.2.1.2.
#[cfg(feature = "epr")]
#[tokio::test]
async fn test_epr_sink_capabilities() {
    let layer = sink();
    let pdo = SinkPowerDataObject::FixedSupply(sink_capabilities::FixedSupply(0x0001_912C));
    let message = extended_message(
        &layer,
        ExtendedMessageType::EprSinkCapabilities,
        Extended::EprSinkCapabilities([pdo].into_iter().collect()),
    );
    let expected = [0x92, 0xA0, 0x04, 0x80, 0x2C, 0x91, 0x01, 0x00, 0x00, 0x00];
    check_transmit(layer, message, &expected).await;
}

#[tokio::test]
async fn test_chunk_request() {
    let mut layer = sink();
    // Chunk 0 of a `Manufacturer_Info` of 30 bytes, from a source.
    let mut chunk_0 = vec![0xA7, 0xF1, 0x1E, 0x80];
    chunk_0.extend([0x55; 26]);
    layer.driver().inject_received_data(&chunk_0);
    layer.driver().inject_received_data(&[0xA1, 0x01]);
    layer
        .driver()
        .inject_received_data(&[0xA7, 0xA3, 0x1E, 0x88, 1, 2, 3, 4, 0, 0]);
    layer.receive_message().await.unwrap();
    assert_sent(
        &mut layer,
        &[
            (Sop::Sop, &[0x81, 0x00]),
            (Sop::Sop, &[0x87, 0x90, 0x00, 0x8C, 0x00, 0x00]),
            (Sop::Sop, &[0x81, 0x02]),
        ],
    );
}

/// Send `data_size` bytes 0, 1, 2, ... to a partner that requests every chunk, and return the chunks.
async fn send_chunks(data_size: usize) -> Vec<Vec<u8>> {
    const MANUFACTURER_INFO: u8 = 7;
    let data: Vec<u8> = (0..data_size).map(|i| i as u8).collect();
    let chunk_count = data_size.div_ceil(26).max(1) as u8;

    let mut layer = source();
    for chunk_number in 0..chunk_count {
        layer.driver().inject_received_data(&good_crc(chunk_number % 8));
        if chunk_number + 1 < chunk_count {
            let request = chunk_request(MANUFACTURER_INFO, chunk_number % 8, chunk_number + 1);
            layer.driver().inject_received_data(&request);
        }
    }
    let header = Header::new_extended(
        *layer.header(),
        Counter::new(CounterType::MessageId),
        ExtendedMessageType::ManufacturerInfo,
        0,
    );
    layer.transmit_chunked(header, Sop::Sop, &data).await.unwrap();

    let mut chunks = Vec::new();
    for chunk_number in 0..chunk_count {
        if chunk_number > 0 {
            // The GoodCRC for the Chunk Request.
            let acknowledged = (chunk_number - 1) % 8;
            assert_eq!(
                layer.driver().probe_transmitted_data(),
                [0xA1, 0x01 | acknowledged << 1]
            );
        }
        chunks.push(layer.driver().probe_transmitted_data().to_vec());
    }
    assert!(!layer.driver().has_transmitted_data());
    chunks
}

/// `head`, the bytes `data` and `padding` zeros.
fn chunk(head: [u8; 4], data: core::ops::Range<usize>, padding: usize) -> Vec<u8> {
    let mut frame = head.to_vec();
    frame.extend(data.map(|i| i as u8));
    frame.extend(vec![0; padding]);
    frame
}

/// Message header, extended header, data and padding of each chunk, per PD 3.2 Sec. 6.2.1.2.
#[tokio::test]
async fn test_chunks() {
    assert_eq!(send_chunks(0).await, [[0xA7, 0x91, 0x00, 0x80, 0x00, 0x00]]);
    assert_eq!(send_chunks(26).await, [chunk([0xA7, 0xF1, 0x1A, 0x80], 0..26, 0)]);
    assert_eq!(
        send_chunks(27).await,
        [
            chunk([0xA7, 0xF1, 0x1B, 0x80], 0..26, 0),
            chunk([0xA7, 0x93, 0x1B, 0x88], 26..27, 1),
        ]
    );
    assert_eq!(
        send_chunks(260).await,
        [
            chunk([0xA7, 0xF1, 0x04, 0x81], 0..26, 0),
            chunk([0xA7, 0xF3, 0x04, 0x89], 26..52, 0),
            chunk([0xA7, 0xF5, 0x04, 0x91], 52..78, 0),
            chunk([0xA7, 0xF7, 0x04, 0x99], 78..104, 0),
            chunk([0xA7, 0xF9, 0x04, 0xA1], 104..130, 0),
            chunk([0xA7, 0xFB, 0x04, 0xA9], 130..156, 0),
            chunk([0xA7, 0xFD, 0x04, 0xB1], 156..182, 0),
            chunk([0xA7, 0xFF, 0x04, 0xB9], 182..208, 0),
            chunk([0xA7, 0xF1, 0x04, 0xC1], 208..234, 0),
            chunk([0xA7, 0xF3, 0x04, 0xC9], 234..260, 0),
        ]
    );
}

/// `Message::to_bytes` leaves the rest of the buffer as it is, and does not pad an extended message.
#[test]
fn test_message_to_bytes() {
    let layer = source();
    let control = ExtendedControl::default().with_message_type(ExtendedControlMessageType::EprGetSinkCap);
    let mut extended = extended_message(
        &layer,
        ExtendedMessageType::ExtendedControl,
        Extended::ExtendedControl(control),
    );
    extended.header = extended.header.with_num_objects(1);
    let vdm = VendorDefined::new(VdmHeader::from(0xFF00_A001), &[0x0102_0304]);
    let vendor_defined = data_message(&layer, DataMessageType::VendorDefined, 2, Data::VendorDefined(vdm));
    let get_sink_cap = Message::new(Header::new_control(
        *layer.header(),
        layer.tx_counter(),
        ControlMessageType::GetSinkCap,
    ));
    for (message, expected) in [
        (get_sink_cap, &[0xA8, 0x01][..]),
        (extended, &[0xB0, 0x91, 0x02, 0x80, 0x02, 0x00]),
        (
            vendor_defined,
            &[0xAF, 0x21, 0x01, 0xA0, 0x00, 0xFF, 0x04, 0x03, 0x02, 0x01],
        ),
    ] {
        let mut buffer = [0xEE; 32];
        let size = message.to_bytes(&mut buffer);
        assert_eq!(&buffer[..size], expected);
        assert!(buffer[size..].iter().all(|byte| *byte == 0xEE));
    }
}

/// The types that write themselves: their number little-endian at the start of the buffer.
#[test]
fn test_objects_to_bytes() {
    const RAW: u32 = 0x9234_5678;
    let headers: [fn(&mut [u8]) -> usize; 3] = [
        |buffer| Header(0x5678).to_bytes(buffer),
        |buffer| ExtendedHeader(0x5678).to_bytes(buffer),
        |buffer| ExtendedControl(0x5678).to_bytes(buffer),
    ];
    for write in headers {
        let mut buffer = [0xEE; 5];
        assert_eq!(write(&mut buffer), 2);
        assert_eq!(buffer, [0x78, 0x56, 0xEE, 0xEE, 0xEE]);
    }

    let objects: [fn(&mut [u8]); 14] = [
        |buffer| assert_eq!(FixedVariableSupply(RAW).to_bytes(buffer), 4),
        |buffer| assert_eq!(Pps(RAW).to_bytes(buffer), 4),
        |buffer| assert_eq!(Avs(RAW).to_bytes(buffer), 4),
        |buffer| request::Battery(RAW).to_bytes(buffer),
        |buffer| vdm::VdmHeaderRaw(RAW).to_bytes(buffer),
        |buffer| vdm::VdmHeader::Structured(vdm::VdmHeaderStructured(RAW)).to_bytes(buffer),
        |buffer| vdm::VdmHeader::Unstructured(vdm::VdmHeaderUnstructured(RAW)).to_bytes(buffer),
        |buffer| vdm::DisplayPortCapabilities(RAW).to_bytes(buffer),
        |buffer| VendorDataObject::VdmHeader(VdmHeader::from(RAW)).to_bytes(buffer),
        |buffer| VendorDataObject::IDHeader(vdm::VdmIdentityHeader(RAW)).to_bytes(buffer),
        |buffer| VendorDataObject::CertStat(vdm::CertStatVDO(RAW)).to_bytes(buffer),
        |buffer| VendorDataObject::Product(vdm::ProductVDO(RAW)).to_bytes(buffer),
        |buffer| VendorDataObject::UFPType(vdm::UFPTypeVDO(RAW)).to_bytes(buffer),
        |buffer| assert_eq!(VendorDefined::new(VdmHeader::from(RAW), &[]).to_bytes(buffer), 4),
    ];
    for write in objects {
        let mut buffer = [0xEE; 5];
        write(&mut buffer);
        assert_eq!(buffer, [0x78, 0x56, 0x34, 0x92, 0xEE]);
    }
}

/// A buffer that is too short never gives a truncated frame.
#[test]
#[should_panic = "the buffer is shorter than the message"]
fn test_message_to_bytes_checks_buffer() {
    let layer = source();
    let vdm = VendorDefined::new(VdmHeader::from(0xFF00_A001), &[0x0102_0304]);
    let message = data_message(&layer, DataMessageType::VendorDefined, 2, Data::VendorDefined(vdm));
    message.to_bytes(&mut [0; 9]);
}

/// A number that does not fit its buffer is not written in part.
#[test]
#[should_panic = "the buffer is shorter than the number"]
fn test_object_to_bytes_checks_buffer() {
    vdm::VdmHeaderStructured(0).to_bytes(&mut [0; 3]);
}
