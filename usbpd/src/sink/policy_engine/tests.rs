//! Tests for the policy engine.

use uom::si::power::watt;

use super::{EprState, Sink};
use crate::counters::{Counter, CounterType};
use crate::dummy::{DUMMY_CAPABILITIES, DummyDriver, DummySinkDevice, DummyTimer, MAX_DATA_MESSAGE_SIZE};
use crate::protocol_layer::message::data::Data;
use crate::protocol_layer::message::data::epr_mode::Action;
use crate::protocol_layer::message::data::request::PowerSource;
use crate::protocol_layer::message::data::source_capabilities::PowerDataObject;
use crate::protocol_layer::message::header::{
    ControlMessageType, DataMessageType, ExtendedMessageType, Header, MessageType,
};
use crate::protocol_layer::message::{Message, Payload};
use crate::sink::device_policy_manager::SinkDpm;
use crate::sink::policy_engine::State;

fn simulate_source_control_message<DPM: SinkDpm>(
    policy_engine: &mut Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DPM>,
    control_message_type: ControlMessageType,
    message_id: u8,
) {
    let header = *policy_engine.protocol_layer.header();
    let mut buf = [0u8; MAX_DATA_MESSAGE_SIZE];

    Message::new(Header::new_control(
        header,
        Counter::new_from_value(CounterType::MessageId, message_id),
        control_message_type,
    ))
    .to_bytes(&mut buf);
    policy_engine.protocol_layer.driver().inject_received_data(&buf);
}

/// Get a header template for simulating source messages (Source/Dfp roles).
/// This flips the roles from the sink's perspective to simulate messages from the source.
fn get_source_header_template() -> Header {
    use crate::protocol_layer::message::header::SpecificationRevision;
    use crate::{DataRole, PowerRole};

    // Source messages have Source/Dfp roles (opposite of sink's Sink/Ufp)
    Header::new_template(DataRole::Dfp, PowerRole::Source, SpecificationRevision::R3_X)
}

/// Simulate an EPR Mode data message from the source with proper API.
/// Returns the serialized bytes for assertion.
fn simulate_source_epr_mode_message<DPM: SinkDpm>(
    policy_engine: &mut Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DPM>,
    action: Action,
    message_id: u8,
) -> heapless::Vec<u8, MAX_DATA_MESSAGE_SIZE> {
    use crate::protocol_layer::message::data::epr_mode::EprModeDataObject;

    let source_header = get_source_header_template();
    let header = Header::new_data(
        source_header,
        Counter::new_from_value(CounterType::MessageId, message_id),
        DataMessageType::EprMode,
        1, // 1 data object (the EprModeDataObject)
    );

    let epr_mode = EprModeDataObject::default().with_action(action);
    let message = Message::new_with_data(header, Data::EprMode(epr_mode));

    let mut buf = [0u8; MAX_DATA_MESSAGE_SIZE];
    let len = message.to_bytes(&mut buf);
    policy_engine.protocol_layer.driver().inject_received_data(&buf[..len]);

    let mut result = heapless::Vec::new();
    result.extend_from_slice(&buf[..len]).unwrap();
    result
}

/// Simulate an EprKeepAliveAck extended control message from the source.
/// Returns the serialized bytes for assertion.
fn simulate_epr_keep_alive_ack<DPM: SinkDpm>(
    policy_engine: &mut Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DPM>,
    message_id: u8,
) -> heapless::Vec<u8, MAX_DATA_MESSAGE_SIZE> {
    use crate::protocol_layer::message::Payload;
    use crate::protocol_layer::message::extended::Extended;
    use crate::protocol_layer::message::extended::extended_control::{ExtendedControl, ExtendedControlMessageType};

    let source_header = get_source_header_template();
    // Create extended message header (num_objects=0 as used in transmit_extended_control_message)
    let header = Header::new_extended(
        source_header,
        Counter::new_from_value(CounterType::MessageId, message_id),
        ExtendedMessageType::ExtendedControl,
        0,
    );

    // Create the message with proper payload
    let mut message = Message::new(header);
    message.payload = Some(Payload::Extended(Extended::ExtendedControl(
        ExtendedControl::default().with_message_type(ExtendedControlMessageType::EprKeepAliveAck),
    )));

    // Serialize and inject
    let mut buf = [0u8; MAX_DATA_MESSAGE_SIZE];
    let len = message.to_bytes(&mut buf);
    policy_engine.protocol_layer.driver().inject_received_data(&buf[..len]);

    let mut result = heapless::Vec::new();
    result.extend_from_slice(&buf[..len]).unwrap();
    result
}

#[tokio::test]
async fn test_negotiation() {
    // Instantiated in `Discovery` state
    let driver = DummyDriver::new();
    let device = DummySinkDevice {};
    let mut policy_engine = Sink::new(driver, device);

    // Provide capabilities
    policy_engine
        .protocol_layer
        .driver()
        .inject_received_data(&DUMMY_CAPABILITIES);

    // `Discovery` -> `WaitForCapabilities`
    policy_engine.run_step().await.unwrap();

    // `WaitForCapabilities` -> `EvaluateCapabilities`
    policy_engine.run_step().await.unwrap();

    let good_crc = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    assert!(matches!(
        good_crc.header.message_type(),
        MessageType::Control(ControlMessageType::GoodCRC)
    ));

    // Simulate `GoodCrc` with ID 0.
    simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 0);

    // `EvaluateCapabilities` -> `SelectCapability`
    policy_engine.run_step().await.unwrap();

    // Simulate `Accept` message.
    simulate_source_control_message(&mut policy_engine, ControlMessageType::Accept, 1);

    // `SelectCapability` -> `TransitionSink`
    policy_engine.run_step().await.unwrap();

    let request_capabilities =
        Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    assert!(matches!(
        request_capabilities.header.message_type(),
        MessageType::Data(DataMessageType::Request)
    ));

    // Simulate `PsRdy` message.
    simulate_source_control_message(&mut policy_engine, ControlMessageType::PsRdy, 2);

    // `TransitionSink` -> `Ready`
    policy_engine.run_step().await.unwrap();
    assert!(matches!(policy_engine.state, State::Ready(..)));

    let good_crc = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    assert!(matches!(
        good_crc.header.message_type(),
        MessageType::Control(ControlMessageType::GoodCRC)
    ));
}

#[tokio::test]
async fn test_epr_negotiation() {
    use crate::dummy::{DUMMY_SPR_CAPS_EPR_CAPABLE, DummySinkEprDevice};

    // Create policy engine with EPR-capable DPM
    let driver = DummyDriver::new();
    let device = DummySinkEprDevice::new();
    let mut policy_engine =
        Sink::<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DummySinkEprDevice>::new(driver, device);

    // === Phase 1: Initial SPR Negotiation ===
    // Using same flow as test_negotiation
    eprintln!("Starting test");

    policy_engine
        .protocol_layer
        .driver()
        .inject_received_data(&DUMMY_SPR_CAPS_EPR_CAPABLE);

    // Discovery -> WaitForCapabilities
    eprintln!("run_step 1");
    policy_engine.run_step().await.unwrap();

    // WaitForCapabilities -> EvaluateCapabilities
    eprintln!("run_step 2");
    policy_engine.run_step().await.unwrap();

    eprintln!("Probing first GoodCRC");
    let good_crc = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    eprintln!("Got first GoodCRC");
    assert!(matches!(
        good_crc.header.message_type(),
        MessageType::Control(ControlMessageType::GoodCRC)
    ));

    // Simulate GoodCRC with ID 0
    simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 0);

    // EvaluateCapabilities -> SelectCapability
    policy_engine.run_step().await.unwrap();

    // Simulate Accept
    simulate_source_control_message(&mut policy_engine, ControlMessageType::Accept, 1);

    // SelectCapability -> TransitionSink
    policy_engine.run_step().await.unwrap();

    let request_capabilities =
        Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    assert!(matches!(
        request_capabilities.header.message_type(),
        MessageType::Data(DataMessageType::Request)
    ));

    // Simulate PsRdy
    simulate_source_control_message(&mut policy_engine, ControlMessageType::PsRdy, 2);

    // TransitionSink -> Ready
    policy_engine.run_step().await.unwrap();
    eprintln!("State after last run_step: {:?}", policy_engine.state);
    assert!(matches!(policy_engine.state, State::Ready(..)));

    eprintln!(
        "Has transmitted data: {}",
        policy_engine.protocol_layer.driver().has_transmitted_data()
    );
    let good_crc = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    eprintln!("Got first GoodCRC: {:?}", good_crc.header.message_type());
    assert!(matches!(
        good_crc.header.message_type(),
        MessageType::Control(ControlMessageType::GoodCRC)
    ));

    // Probe any remaining messages from Phase 1
    while policy_engine.protocol_layer.driver().has_transmitted_data() {
        let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
        eprintln!("Draining leftover message: {:?}", msg.header.message_type());
    }

    eprintln!("\n=== Phase 1 Complete: SPR negotiation at 20V ===\n");

    // === Phase 2: EPR Mode Entry ===
    // Per PD 3.2 Sec. 8.3.3.26.2, EPR mode entry flow:
    // 1. Sink sends EPR_Mode (Enter), starts SenderResponseTimer
    // 2. Source sends EnterAcknowledged
    // 3. Source performs cable discovery (we skip this in test)
    // 4. Source sends EnterSucceeded
    eprintln!("=== Phase 2: EPR Mode Entry ===");

    // Ready -> EprModeEntry (DPM triggers EnterEprMode event)
    policy_engine.run_step().await.unwrap();
    eprintln!("State after DPM event: {:?}", policy_engine.state);

    // Inject GoodCRC for EPR_Mode (Enter) that will be transmitted
    simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 1);

    // Inject EPR_Mode (EnterAcknowledged) using proper API
    // From capture line 78-81: RAW[6]: AA 19 00 00 00 02 (Source, msg_id=4)
    let epr_enter_ack_bytes = simulate_source_epr_mode_message(
        &mut policy_engine,
        Action::EnterAcknowledged,
        4, // message_id from capture
    );
    // Assert bytes match the real capture
    assert_eq!(
        &epr_enter_ack_bytes[..],
        &[0xAA, 0x19, 0x00, 0x00, 0x00, 0x02],
        "EPR EnterAcknowledged bytes should match capture"
    );

    // EprModeEntry: sends EPR_Mode (Enter), receives EnterAcknowledged -> EprEntryWaitForResponse
    match policy_engine.run_step().await {
        Ok(_) => eprintln!("EprModeEntry run_step succeeded"),
        Err(e) => eprintln!("EprModeEntry run_step failed: {:?}", e),
    }
    eprintln!("State after EprModeEntry: {:?}", policy_engine.state);

    // Probe EPR_Mode (Enter) message
    let epr_enter_bytes = policy_engine.protocol_layer.driver().probe_transmitted_data();
    let epr_enter = Message::from_bytes(&epr_enter_bytes).unwrap();
    eprintln!("Probed message type: {:?}", epr_enter.header.message_type());
    assert!(matches!(
        epr_enter.header.message_type(),
        MessageType::Data(DataMessageType::EprMode)
    ));
    if let Some(Payload::Data(Data::EprMode(mode))) = epr_enter.payload {
        assert_eq!(mode.action(), Action::Enter);
    } else {
        panic!("Expected EprMode Enter payload");
    }
    // Assert EPR_Mode Enter bytes match capture line 71-74: RAW[6]: 8A 14 00 00 00 01
    // Note: Our test starts from different state so message_id may differ
    eprintln!("EPR_Mode Enter bytes: {:02X?}", &epr_enter_bytes[..]);

    // Probe GoodCRC for EnterAcknowledged
    let good_crc = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    eprintln!("Probed GoodCRC for EnterAck: {:?}", good_crc.header.message_type());
    assert!(matches!(
        good_crc.header.message_type(),
        MessageType::Control(ControlMessageType::GoodCRC)
    ));

    // Inject EPR_Mode (EnterSucceeded) using proper API
    // From capture line 85-88: RAW[6]: AA 1B 00 00 00 03 (Source, msg_id=5)
    let epr_enter_succeeded_bytes = simulate_source_epr_mode_message(
        &mut policy_engine,
        Action::EnterSucceeded,
        5, // message_id from capture
    );
    // Assert bytes match the real capture
    assert_eq!(
        &epr_enter_succeeded_bytes[..],
        &[0xAA, 0x1B, 0x00, 0x00, 0x00, 0x03],
        "EPR EnterSucceeded bytes should match capture"
    );

    // EprEntryWaitForResponse receives EnterSucceeded -> EprWaitForCapabilities
    policy_engine.run_step().await.unwrap();
    eprintln!("State after EnterSucceeded: {:?}", policy_engine.state);

    // Probe GoodCRC for EnterSucceeded
    let good_crc = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    assert!(matches!(
        good_crc.header.message_type(),
        MessageType::Control(ControlMessageType::GoodCRC)
    ));

    eprintln!("=== Phase 2 Complete: EPR mode entry succeeded ===\n");

    // === Phase 3: Chunked EPR Source Capabilities ===
    // This follows the real-world capture flow per PD 3.2 Sec. 6.12.2.1.2:
    // 1. Source sends chunk 0 -> Sink sends GoodCRC
    // 2. Sink sends Chunk Request (chunk=1) -> Source sends GoodCRC
    // 3. Source sends chunk 1 -> Sink sends GoodCRC
    use crate::dummy::{DUMMY_EPR_SOURCE_CAPS_CHUNK_0, DUMMY_EPR_SOURCE_CAPS_CHUNK_1};

    eprintln!("=== Phase 3: Chunked EPR Source Capabilities ===");

    // Source sends EPR_Source_Capabilities chunk 0
    policy_engine
        .protocol_layer
        .driver()
        .inject_received_data(&DUMMY_EPR_SOURCE_CAPS_CHUNK_0);

    // Inject GoodCRC for the Chunk Request that sink will send after receiving chunk 0
    // The chunk request message ID will be based on tx_message counter
    simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 2);

    // Source sends chunk 1 after receiving the chunk request
    policy_engine
        .protocol_layer
        .driver()
        .inject_received_data(&DUMMY_EPR_SOURCE_CAPS_CHUNK_1);

    // EprWaitForCapabilities -> Protocol layer:
    // - receives chunk 0, sends GoodCRC
    // - sends chunk request, waits for GoodCRC
    // - receives chunk 1, sends GoodCRC
    // - assembles message -> EvaluateCapabilities
    policy_engine.run_step().await.unwrap();

    // Probe GoodCRC for chunk 0
    let good_crc_0 = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    eprintln!("Chunk 0 GoodCRC: {:?}", good_crc_0.header.message_type());
    assert!(matches!(
        good_crc_0.header.message_type(),
        MessageType::Control(ControlMessageType::GoodCRC)
    ));

    // Probe the Chunk Request message (per PD 3.2 Sec. 6.12.2.1.2.4)
    // Chunk requests are parsed as ChunkedExtendedMessage error, so we use parse_extended_chunk
    let chunk_req_data = policy_engine.protocol_layer.driver().probe_transmitted_data();
    let (chunk_req_header, chunk_req_ext_header, _chunk_data) = Message::parse_extended_chunk(&chunk_req_data).unwrap();
    eprintln!(
        "Chunk Request: type={:?}, chunk_number={}, request_chunk={}",
        chunk_req_header.message_type(),
        chunk_req_ext_header.chunk_number(),
        chunk_req_ext_header.request_chunk()
    );
    assert!(
        chunk_req_header.extended(),
        "Chunk request should be an extended message"
    );
    assert!(matches!(
        chunk_req_header.message_type(),
        MessageType::Extended(ExtendedMessageType::EprSourceCapabilities)
    ));
    assert!(chunk_req_ext_header.request_chunk(), "Should be a chunk request");
    assert_eq!(chunk_req_ext_header.chunk_number(), 1, "Should request chunk 1");

    // Probe GoodCRC for chunk 1
    let good_crc_1 = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    eprintln!("Chunk 1 GoodCRC: {:?}", good_crc_1.header.message_type());
    assert!(matches!(
        good_crc_1.header.message_type(),
        MessageType::Control(ControlMessageType::GoodCRC)
    ));

    eprintln!("=== Phase 3 Complete: EPR caps assembled (with chunk request per spec) ===\n");

    // === Phase 4: EPR Power Negotiation ===
    // Selects PDO#8 (28V @ 5A = 140W)
    eprintln!("=== Phase 4: EPR Power Negotiation ===");

    // EvaluateCapabilities -> DPM.request() selects EPR PDO#8 (28V) -> SelectCapability
    policy_engine.run_step().await.unwrap();
    eprintln!("State after evaluate: {:?}", policy_engine.state);

    // Inject GoodCRC for the EprRequest that will be transmitted
    // Note: TX message counter is now 3 (after chunk request in Phase 3 incremented it from 2 to 3)
    simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 3);

    // Also inject Accept message that SelectCapability will wait for after transmitting
    simulate_source_control_message(&mut policy_engine, ControlMessageType::Accept, 0);

    // SelectCapability -> sends EprRequest, waits for Accept -> TransitionSink
    policy_engine.run_step().await.unwrap();

    // Probe the EPR Request
    let epr_request = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    eprintln!(
        "EPR Request: {:?} (message_id={})",
        epr_request.header.message_type(),
        epr_request.header.message_id()
    );
    assert!(matches!(
        epr_request.header.message_type(),
        MessageType::Data(DataMessageType::EprRequest)
    ));

    // Verify EPR Request selects PDO#8 (28V)
    if let Some(Payload::Data(Data::Request(PowerSource::EprRequest(epr)))) = &epr_request.payload {
        let object_pos = epr.object_position();
        eprintln!("EPR Request: PDO#{} (RDO=0x{:08X})", object_pos, epr.rdo);
        assert_eq!(object_pos, 8, "Should request PDO#8 (28V) to match real capture");

        // Verify it's the 28V PDO
        if let PowerDataObject::FixedSupply(fixed) = epr.pdo {
            assert_eq!(fixed.raw_voltage(), 560, "28V = 560 * 50mV");
            assert_eq!(fixed.raw_max_current(), 500, "5A = 500 * 10mA");
        }
    } else {
        panic!("Expected EprRequest payload");
    }

    // Drain any leftover messages
    eprintln!(
        "Has transmitted data before drain: {}",
        policy_engine.protocol_layer.driver().has_transmitted_data()
    );
    while policy_engine.protocol_layer.driver().has_transmitted_data() {
        let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
        eprintln!("Draining: {:?}", msg.header.message_type());
    }
    eprintln!(
        "Has transmitted data after drain: {}",
        policy_engine.protocol_layer.driver().has_transmitted_data()
    );

    // Inject PsRdy that TransitionSink will wait for
    simulate_source_control_message(&mut policy_engine, ControlMessageType::PsRdy, 1);

    // TransitionSink waits for PsRdy -> Ready
    policy_engine.run_step().await.unwrap();

    // Probe any GoodCRCs we transmitted (for Accept and PsRdy messages we received)
    while policy_engine.protocol_layer.driver().has_transmitted_data() {
        let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
        eprintln!("Phase 4 transmitted: {:?}", msg.header.message_type());
        assert!(matches!(
            msg.header.message_type(),
            MessageType::Control(ControlMessageType::GoodCRC)
        ));
    }

    // Verify we're in Ready state with EPR power
    assert!(matches!(policy_engine.state, State::Ready(..)));
    eprintln!("Final state: {:?}", policy_engine.state);

    eprintln!("=== Phase 4 Complete: EPR power negotiation at 28V/5A (140W) ===\n");

    // === Phase 5: EPR Keep-Alive ===
    // Per PD 3.2 Sec. 8.3.3.3.11, sink must send EprKeepAlive periodically in EPR mode.
    // Real capture shows multiple keep-alive exchanges after EPR contract (lines 145-214).
    // We manually transition to EprKeepAlive state to test this flow, simulating multiple
    // keep-alive cycles to verify the sink continues sending them.
    eprintln!("=== Phase 5: EPR Keep-Alive (multiple cycles) ===");

    // Test multiple keep-alive cycles to verify the sink keeps sending them
    // Real capture shows 7 keep-alive exchanges - we'll test 3 to verify the pattern
    // From capture (lines 152-183), EprKeepAliveAck messages have Source/Dfp roles.
    let mut sink_tx_counter = 4u8; // Sink TX counter after EPR Request
    let mut source_tx_counter = 2u8; // Source TX counter (increments with each message source sends)

    // Expected EprKeepAliveAck bytes from capture (for first 3 cycles):
    // Cycle 1 (msg_id=2): B0 95 02 80 04 00
    // Cycle 2 (msg_id=3): B0 97 02 80 04 00
    // Cycle 3 (msg_id=4): B0 99 02 80 04 00
    // Note: Header changes based on msg_id, but extended header (02 80) and payload (04 00) stay same

    for cycle in 1..=3 {
        eprintln!("--- Keep-Alive cycle {} ---", cycle);

        // Manually set state to EprKeepAlive (normally triggered by SinkEPRKeepAliveTimer in Ready state)
        if let State::Ready(_) = policy_engine.state.clone() {
            policy_engine.state = State::EprMode(crate::sink::policy_engine::EprState::KeepAlive);
        } else {
            panic!("Expected Ready state before keep-alive cycle {}", cycle);
        }

        // Inject GoodCRC for the EprKeepAlive message that will be transmitted
        simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, sink_tx_counter);
        sink_tx_counter = sink_tx_counter.wrapping_add(1);

        // Inject EprKeepAliveAck response from source with correct message ID
        let keep_alive_ack_bytes = simulate_epr_keep_alive_ack(&mut policy_engine, source_tx_counter);
        eprintln!("  EprKeepAliveAck bytes: {:02X?}", &keep_alive_ack_bytes[..]);
        // Verify payload matches capture pattern
        // The extended header data_size=2 (low byte 0x02), and the chunked bit may or may not be set
        // (spec allows both). Real capture shows chunked=true (0x80), but our impl uses chunked=false (0x00)
        // Payload: 04 00 (ExtendedControl with EprKeepAliveAck type)
        assert_eq!(keep_alive_ack_bytes[2] & 0x1F, 0x02, "data_size should be 2");
        assert_eq!(
            &keep_alive_ack_bytes[4..],
            &[0x04, 0x00],
            "EprKeepAliveAck payload should match capture"
        );
        source_tx_counter = source_tx_counter.wrapping_add(1);

        // EprKeepAlive sends keep-alive, receives ack -> Ready
        policy_engine.run_step().await.unwrap();

        // Probe the EprKeepAlive message
        let keep_alive_bytes = policy_engine.protocol_layer.driver().probe_transmitted_data();
        let keep_alive = Message::from_bytes(&keep_alive_bytes).unwrap();
        eprintln!("  EprKeepAlive sent: {:?}", keep_alive.header.message_type());
        assert!(matches!(
            keep_alive.header.message_type(),
            MessageType::Extended(ExtendedMessageType::ExtendedControl)
        ));

        // Verify it's actually an EprKeepAlive message
        if let Some(Payload::Extended(crate::protocol_layer::message::extended::Extended::ExtendedControl(ctrl))) =
            &keep_alive.payload
        {
            assert_eq!(
                ctrl.try_message_type(),
                Ok(
                    crate::protocol_layer::message::extended::extended_control::ExtendedControlMessageType::EprKeepAlive
                ),
                "Expected EprKeepAlive message type"
            );
        } else {
            panic!("Expected ExtendedControl payload with EprKeepAlive");
        }
        // Verify EprKeepAlive payload matches capture pattern
        // From capture (e.g. line 145-148): 90 9A 02 80 03 00
        // Extended header data_size=2, Payload: 03 00 (EprKeepAlive type)
        // Note: chunked bit may differ between our impl (0x00) and capture (0x80)
        assert_eq!(keep_alive_bytes[2] & 0x1F, 0x02, "data_size should be 2");
        assert_eq!(
            &keep_alive_bytes[4..],
            &[0x03, 0x00],
            "EprKeepAlive payload should match capture"
        );

        // Probe GoodCRC for EprKeepAliveAck
        let good_crc = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
        assert!(matches!(
            good_crc.header.message_type(),
            MessageType::Control(ControlMessageType::GoodCRC)
        ));

        // Verify we're back in Ready state (ready for next keep-alive cycle)
        assert!(matches!(policy_engine.state, State::Ready(..)));
        eprintln!("  Returned to Ready state");
    }

    eprintln!("=== Phase 5 Complete: {} EPR keep-alive cycles succeeded ===\n", 3);
    eprintln!("=== Full EPR negotiation test PASSED ===");
}

/// A successful `PR_Swap` handoff must exit the policy engine with
/// `RunResult::SwapToSource` instead of continuing the loop.
#[tokio::test]
async fn test_pr_swap_to_source_startup_exits() {
    let driver = DummyDriver::new();
    let device = DummySinkDevice {};
    let mut policy_engine =
        Sink::<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DummySinkDevice>::new(driver, device);

    policy_engine.state = State::PrSwapToSourceStartup;

    let result = policy_engine.run_step().await.unwrap();
    assert!(
        matches!(result, crate::PolicyEngineResult::Exit(crate::RunResult::SwapToSource)),
        "run_step from PrSwapToSourceStartup must yield Exit(SwapToSource), got {:?}",
        result
    );
}

/// An `EPR_Mode` frame without a usable data object must Soft Reset.
#[tokio::test]
async fn test_epr_mode_entry_unknown_payload_soft_resets() {
    // Without its data object the frame is damaged and dropped, and the wait times out.
    // With a reserved action it parses as `Data::Unknown`.
    for data_object in [&[][..], &[0, 0, 0, 0], &[0, 0, 0, 6]] {
        let driver = DummyDriver::new();
        let device = DummySinkDevice {};
        let mut policy_engine =
            Sink::<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DummySinkDevice>::new(driver, device);

        policy_engine.state = State::EprMode(EprState::Entry(crate::units::Power::new::<watt>(140)));

        // The GoodCRC for `EPR_Mode (Enter)`, then the response.
        simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 0);
        policy_engine
            .protocol_layer
            .driver()
            .inject_received_data(&source_data_frame(DataMessageType::EprMode, 0, 1, data_object));

        // `EprModeEntry` sends `EPR_Mode (Enter)`, reads the malformed response and must not panic.
        policy_engine.run_step().await.unwrap();

        assert!(
            matches!(policy_engine.state, State::SendSoftReset),
            "malformed EPR_Mode payload must transition to SendSoftReset, got {:?}",
            policy_engine.state
        );
        // Sent once: the response was read, not the retries exceeded.
        policy_engine.protocol_layer.driver().probe_transmitted_data();
        if !data_object.is_empty() {
            policy_engine.protocol_layer.driver().probe_transmitted_data(); // GoodCRC for the response
        }
        assert!(!policy_engine.protocol_layer.driver().has_transmitted_data());
    }
}

/// A data message from the source with any payload.
fn source_data_frame(
    message_type: DataMessageType,
    message_id: u8,
    num_objects: u8,
    payload: &[u8],
) -> heapless::Vec<u8, MAX_DATA_MESSAGE_SIZE> {
    let header = Header::new_data(
        get_source_header_template(),
        Counter::new_from_value(CounterType::MessageId, message_id),
        message_type,
        num_objects,
    );
    let mut frame = heapless::Vec::from_slice(&header.0.to_le_bytes()).unwrap();
    frame.extend_from_slice(payload).unwrap();
    frame
}

/// A bad message in an EPR contract is answered with `Not_Supported`. Only `EPR_Mode (Exit)` ends the contract.
#[tokio::test]
async fn test_bad_message_keeps_epr_contract() {
    use crate::Contract;
    use crate::dummy::{get_dummy_source_capabilities, get_source_capability_request};
    use crate::protocol_layer::message::data::source_capabilities::SourceCapabilities;
    use crate::sink::policy_engine::Mode;

    // `EPR_Source_Capabilities` whose first PDO is an AVS APDO (not 5 V), and without any PDO.
    let mut avs_first = heapless::Vec::<u8, MAX_DATA_MESSAGE_SIZE>::new();
    avs_first
        .extend_from_slice(&[0xB1, 0x90, 0x04, 0x80, 0, 0, 0, 0xC0])
        .unwrap();
    let mut no_pdo = heapless::Vec::<u8, MAX_DATA_MESSAGE_SIZE>::new();
    no_pdo.extend_from_slice(&[0xB1, 0x90, 0x00, 0x80, 0, 0]).unwrap();

    for frame in [
        source_data_frame(DataMessageType::EprMode, 0, 1, &[0, 0, 0, 0]),
        source_data_frame(DataMessageType::EprMode, 0, 1, &[0, 0, 0, 3]),
        avs_first,
        no_pdo,
    ] {
        let mut policy_engine: Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, _> =
            Sink::new(DummyDriver::new(), DummySinkDevice {});
        policy_engine.source_capabilities = Some(SourceCapabilities(
            heapless::Vec::from_slice(&get_dummy_source_capabilities()).unwrap(),
        ));
        policy_engine.contract = Contract::Explicit(get_source_capability_request());
        policy_engine.mode = Mode::Epr;
        policy_engine.state = State::Ready(false);

        policy_engine.protocol_layer.driver().inject_received_data(&frame);
        policy_engine.run_step().await.unwrap();
        assert!(
            matches!(policy_engine.state, State::SendNotSupported),
            "{:?} after {frame:02x?}",
            policy_engine.state
        );

        policy_engine.protocol_layer.driver().probe_transmitted_data(); // GoodCRC
        simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 0);
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::Ready(_)));
        assert!(matches!(policy_engine.contract, Contract::Explicit(_)));
        assert!(policy_engine.mode == Mode::Epr);
    }
}

/// Capabilities without the 5 V PDO are no offer: the sink waits for proper ones.
#[tokio::test]
async fn test_capabilities_without_5v_are_not_evaluated() {
    let mut policy_engine: Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, _> =
        Sink::new(DummyDriver::new(), DummySinkDevice {});
    policy_engine.run_step().await.unwrap(); // `Discovery` -> `WaitForCapabilities`

    let pps_first = source_data_frame(DataMessageType::SourceCapabilities, 0, 1, &DUMMY_CAPABILITIES[18..22]);
    let mut proper = DUMMY_CAPABILITIES;
    proper[1] |= 1 << 1; // MessageID 1
    for frame in [&pps_first[..], &proper] {
        assert!(matches!(policy_engine.state, State::WaitForCapabilities));
        policy_engine.protocol_layer.driver().inject_received_data(frame);
        policy_engine.run_step().await.unwrap();
    }
    assert!(matches!(policy_engine.state, State::EvaluateCapabilities(_)));
}

#[tokio::test]
async fn test_detach_exits_and_resets() {
    use usbpd_traits::DriverRxError;

    use crate::RunResult;

    let mut policy_engine: Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, _> =
        Sink::new(DummyDriver::new(), DummySinkDevice {});
    policy_engine
        .protocol_layer
        .driver()
        .inject_receive_error(DriverRxError::Detached);

    // `Discovery` -> `WaitForCapabilities`, where the detach arrives.
    assert!(matches!(policy_engine.run().await, Ok(RunResult::Detached)));
    assert!(matches!(policy_engine.state, State::Startup));
    assert!(policy_engine.source_capabilities.is_none());

    // The next run negotiates from scratch.
    policy_engine
        .protocol_layer
        .driver()
        .inject_received_data(&DUMMY_CAPABILITIES);
    policy_engine.run_step().await.unwrap(); // `Startup` -> `Discovery`
    policy_engine.run_step().await.unwrap(); // `Discovery` -> `WaitForCapabilities`
    policy_engine.run_step().await.unwrap(); // `WaitForCapabilities` -> `EvaluateCapabilities`
    assert!(matches!(policy_engine.state, State::EvaluateCapabilities(_)));
}

mod vdm {
    use usbpd_traits::Sop;

    use super::*;
    use crate::Contract;
    use crate::dummy::get_source_capability_request;
    use crate::protocol_layer::message::data::source_capabilities::SourceCapabilities;
    use crate::sink::device_policy_manager::{
        DevicePolicyManager, DrpDevicePolicyManager, EprDevicePolicyManager, Event,
    };
    use crate::vdm::{
        PD_SID, VdmCommand, VdmCommandType, VdmDevicePolicyManager, VdmHeader, VdmHeaderStructured, VdmResponse,
        VendorDefined,
    };

    /// A sink DPM that records VDMs and answers Discover Identity requests.
    #[derive(Default)]
    struct VdmSink {
        received: std::vec::Vec<(Sop, VendorDefined)>,
        not_sent: std::vec::Vec<Sop>,
        event: Option<Event>,
    }

    impl DevicePolicyManager for VdmSink {
        async fn get_event(&mut self, _source_capabilities: &SourceCapabilities) -> Event {
            match self.event.take() {
                Some(event) => event,
                None => core::future::pending().await,
            }
        }
    }
    impl DrpDevicePolicyManager for VdmSink {}
    impl EprDevicePolicyManager for VdmSink {}
    impl SinkDpm for VdmSink {}

    impl VdmDevicePolicyManager for VdmSink {
        async fn vdm_received(&mut self, sop: Sop, vdm: &VendorDefined) -> VdmResponse {
            self.received.push((sop, vdm.clone()));
            match vdm.structured() {
                Some(header)
                    if header.command() == VdmCommand::DiscoverIdentity
                        && header.command_type() == VdmCommandType::InitiatorREQ =>
                {
                    VdmResponse::Reply(VendorDefined::new(
                        VdmHeader::Structured(header.response(VdmCommandType::ResponderACK)),
                        &[0x1234, 0, 0],
                    ))
                }
                _ => VdmResponse::Ignore,
            }
        }

        async fn vdm_not_sent(&mut self, sop: Sop) {
            self.not_sent.push(sop);
        }
    }

    fn discover_identity(command_type: VdmCommandType) -> VendorDefined {
        VendorDefined::new(
            VdmHeader::Structured(VdmHeaderStructured::new(
                PD_SID,
                VdmCommand::DiscoverIdentity,
                command_type,
            )),
            &[],
        )
    }

    /// Serialized VDM from the source on any SOP.
    fn vdm_bytes(vdm: &VendorDefined, message_id: u8) -> heapless::Vec<u8, MAX_DATA_MESSAGE_SIZE> {
        let header = Header::new_data(
            get_source_header_template(),
            Counter::new_from_value(CounterType::MessageId, message_id),
            DataMessageType::VendorDefined,
            vdm.num_objects(),
        );
        let mut buf = [0u8; MAX_DATA_MESSAGE_SIZE];
        let len = Message::new_with_data(header, Data::VendorDefined(vdm.clone())).to_bytes(&mut buf);
        heapless::Vec::from_slice(&buf[..len]).unwrap()
    }

    fn sink_in_ready<DPM: SinkDpm>(dpm: DPM) -> Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DPM> {
        let mut policy_engine = Sink::new(DummyDriver::new(), dpm);
        policy_engine.source_capabilities = Some(SourceCapabilities(
            heapless::Vec::from_slice(&crate::dummy::get_dummy_source_capabilities()).unwrap(),
        ));
        policy_engine.contract = Contract::Explicit(get_source_capability_request());
        policy_engine.state = State::Ready(false);
        policy_engine
    }

    fn transmitted(
        policy_engine: &mut Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, impl SinkDpm>,
    ) -> (Sop, Message) {
        let (sop, data) = policy_engine.protocol_layer.driver().probe_transmitted_sop_data();
        (sop, Message::from_bytes(&data).unwrap())
    }

    #[tokio::test]
    async fn test_vdm_request_goes_to_dpm_and_is_answered() {
        let mut policy_engine = sink_in_ready(VdmSink::default());
        let request = discover_identity(VdmCommandType::InitiatorREQ);
        policy_engine
            .protocol_layer
            .driver()
            .inject_received_data(&vdm_bytes(&request, 3));

        // `Ready` -> `ReceivedVdm` -> `SendVdm`
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::ReceivedVdm(Sop::Sop, _)));
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::SendVdm(Sop::Sop, _)));
        assert_eq!(policy_engine.device_policy_manager.received, [(Sop::Sop, request)]);

        // `SendVdm` -> `Ready`
        simulate_source_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 0);
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::Ready(false)));

        let (_, good_crc) = transmitted(&mut policy_engine);
        assert_eq!(
            good_crc.header.message_type(),
            MessageType::Control(ControlMessageType::GoodCRC)
        );
        let (sop, reply) = transmitted(&mut policy_engine);
        assert_eq!(sop, Sop::Sop);
        let Some(Payload::Data(Data::VendorDefined(reply))) = reply.payload else {
            panic!("expected a VDM, got {:?}", reply);
        };
        assert_eq!(reply.structured().unwrap().command_type(), VdmCommandType::ResponderACK);
        assert_eq!(&reply.vdos[..], &[0x1234, 0, 0]);
    }

    #[tokio::test]
    async fn test_vdm_default_dpm_answers_not_supported() {
        let mut policy_engine = sink_in_ready(DummySinkDevice {});
        policy_engine
            .protocol_layer
            .driver()
            .inject_received_data(&vdm_bytes(&discover_identity(VdmCommandType::InitiatorREQ), 3));

        policy_engine.run_step().await.unwrap();
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::SendNotSupported));
    }

    #[tokio::test]
    async fn test_cable_vdm_goes_to_dpm_other_cable_traffic_is_ignored() {
        let mut policy_engine = sink_in_ready(VdmSink::default());
        let response = discover_identity(VdmCommandType::ResponderACK);
        let accept = {
            let mut buf = [0u8; 2];
            Message::new(Header::new_control(
                get_source_header_template(),
                Counter::new_from_value(CounterType::MessageId, 1),
                ControlMessageType::Accept,
            ))
            .to_bytes(&mut buf);
            buf
        };
        let driver = policy_engine.protocol_layer.driver();
        driver.inject_received_sop_data(Sop::SopPrime, &accept);
        driver.inject_received_sop_data(Sop::SopPrime, &vdm_bytes(&response, 2));

        // The SOP' Accept leaves the sink in `Ready`.
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::Ready(false)));

        // The SOP' VDM goes to the DPM, which ignores the response.
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::ReceivedVdm(Sop::SopPrime, _)));
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::Ready(false)));
        assert_eq!(
            policy_engine.device_policy_manager.received,
            [(Sop::SopPrime, response)]
        );

        // Both were acknowledged on SOP'.
        assert_eq!(transmitted(&mut policy_engine).0, Sop::SopPrime);
        assert_eq!(transmitted(&mut policy_engine).0, Sop::SopPrime);
        assert!(!policy_engine.protocol_layer.driver().has_transmitted_data());
    }

    #[tokio::test]
    async fn test_unacknowledged_cable_vdm_does_not_soft_reset() {
        let request = discover_identity(VdmCommandType::InitiatorREQ);
        let mut policy_engine = sink_in_ready(VdmSink {
            event: Some(Event::SendVdm(Sop::SopPrime, request.clone())),
            ..Default::default()
        });

        // `Ready` -> `SendVdm`; nobody answers on SOP'.
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::SendVdm(Sop::SopPrime, _)));
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::Ready(false)));
        assert_eq!(policy_engine.device_policy_manager.not_sent, [Sop::SopPrime]);

        // Sent once plus the retries, all on SOP'.
        let mut count = 0;
        while policy_engine.protocol_layer.driver().has_transmitted_data() {
            let (sop, message) = transmitted(&mut policy_engine);
            assert_eq!(sop, Sop::SopPrime);
            assert!(matches!(message.payload, Some(Payload::Data(Data::VendorDefined(_)))));
            count += 1;
        }
        assert_eq!(count, 3);
    }
}

/// An observer given to the sink sees its traffic and the detach, stays across `re_attach`, and comes back from
/// `deconstruct`.
#[tokio::test]
async fn test_observer_through_detach_and_re_attach() {
    use usbpd_traits::{DriverRxError, Sop};

    use crate::RunResult;
    use crate::dummy::{Observed, RecordingObserver};

    let mut observer = RecordingObserver::default();
    let mut policy_engine: Sink<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, _, _> =
        Sink::new_observed(DummyDriver::new(), DummySinkDevice {}, &mut observer);
    policy_engine
        .protocol_layer
        .driver()
        .inject_received_data(&DUMMY_CAPABILITIES);
    policy_engine.run_step().await.unwrap(); // `Discovery` -> `WaitForCapabilities`
    policy_engine.run_step().await.unwrap(); // `WaitForCapabilities` -> `EvaluateCapabilities`
    let good_crc = policy_engine.protocol_layer.driver().probe_transmitted_data().to_vec();

    policy_engine.re_attach(DummyDriver::new());
    policy_engine
        .protocol_layer
        .driver()
        .inject_receive_error(DriverRxError::Detached);
    // The run goes on in `EvaluateCapabilities`: the Request goes out on the new driver, then the detach comes.
    assert!(matches!(policy_engine.run().await, Ok(RunResult::Detached)));
    let (mut driver, _dpm, _observer) = policy_engine.deconstruct();
    let request = driver.probe_transmitted_data().to_vec();

    assert_eq!(
        observer.log,
        [
            Observed::Received(Sop::Sop, DUMMY_CAPABILITIES.to_vec()),
            Observed::Transmitted(Sop::Sop, good_crc, Ok(())),
            Observed::Transmitted(Sop::Sop, request, Ok(())),
            Observed::Detached,
        ]
    );
}
