//! Tests for the policy engine.

use super::Source;
use crate::counters::{Counter, CounterType};
use crate::dummy::{
    DummyDriver, DummyDualRoleDevice, DummySourceDevice, DummyTimer, MAX_DATA_MESSAGE_SIZE,
    get_dummy_source_capabilities,
};
use crate::protocol_layer::message::Message;
use crate::protocol_layer::message::data::Data;
use crate::protocol_layer::message::data::request::{CurrentRequest, FixedVariableSupply, PowerSource, VoltageRequest};
use crate::protocol_layer::message::data::source_capabilities::SourceCapabilities;
use crate::protocol_layer::message::header::{ControlMessageType, DataMessageType, Header, MessageType};
use crate::source::device_policy_manager::{CapabilityResponse, SourceDpm};
use crate::source::policy_engine::{DataRoleSwap, FastPowerRoleSwap, PowerRoleSwap, State, SwapState};

fn simulate_sink_control_message<DPM: SourceDpm>(
    policy_engine: &mut Source<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DPM>,
    control_message_type: ControlMessageType,
    message_id: u8,
) {
    let mut buf = [0u8; MAX_DATA_MESSAGE_SIZE];

    Message::new(Header::new_control(
        get_sink_header_template(),
        Counter::new_from_value(CounterType::MessageId, message_id),
        control_message_type,
    ))
    .to_bytes(&mut buf);
    policy_engine.protocol_layer.driver().inject_received_data(&buf);
}

/// Get a header template for simulating sink messages (Sink/Ufp roles).
/// This flips the roles from the source's perspective to simulate messages from the sink.
fn get_sink_header_template() -> Header {
    use crate::protocol_layer::message::header::SpecificationRevision;
    use crate::{DataRole, PowerRole};

    // Non-DRP Sink messages have Sink/Ufp roles (opposite of source's Source/Dfp)
    Header::new_template(DataRole::Ufp, PowerRole::Sink, SpecificationRevision::R3_X)
}

fn request_capability_message(message_id: u8, highest_power: bool) -> Message {
    let source_capabilities =
        SourceCapabilities(heapless::Vec::from_slice(get_dummy_source_capabilities().as_slice()).unwrap());
    let header = Header::new_data(
        get_sink_header_template(),
        Counter::new_from_value(CounterType::MessageId, message_id),
        DataMessageType::Request,
        1, // 1 data object (the RDO)
    );

    let data = match highest_power {
        true => Data::Request(
            PowerSource::new_fixed(CurrentRequest::Highest, VoltageRequest::Highest, &source_capabilities).unwrap(),
        ),
        false => Data::Request(
            PowerSource::new_fixed(CurrentRequest::Highest, VoltageRequest::Safe5V, &source_capabilities).unwrap(),
        ),
    };

    Message::new_with_data(header, data)
}

fn simulate_sink_request<DPM: SourceDpm>(
    policy_engine: &mut Source<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DPM>,
    message_id: u8,
    highest_power: bool,
) {
    let message = request_capability_message(message_id, highest_power);
    let mut buf = [0u8; MAX_DATA_MESSAGE_SIZE];
    let len = message.to_bytes(&mut buf);

    policy_engine.protocol_layer.driver().inject_received_data(&buf[..len]);
}

async fn run_test_step<DPM: SourceDpm>(
    policy_engine: &mut Source<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DPM>,
    _new_state: &State,
    step_number: usize,
) {
    policy_engine.run_step().await.unwrap();
    eprintln!("- Ran Step {step_number}: {0:?}", policy_engine.state);
    if !matches!(&policy_engine.state, _new_state) {
        error!(
            "Policy Engine State {0:?} did not match assumed new state {1:?}",
            policy_engine.state, _new_state
        );
    }
}

/// A frame that is too short for its headers arrives while the source waits for the GoodCRC to its capabilities.
#[tokio::test]
async fn test_damaged_frame_after_source_capabilities() {
    let mut policy_engine = Source::new(DummyDriver::new(), DummySourceDevice, false);
    policy_engine
        .protocol_layer
        .driver()
        .inject_received_data(&[0x57, 0x86]);

    // The negotiation goes on as without it. The GoodCRC is the next frame.
    skip_to_ready(&mut policy_engine).await;
}

/// Damaged frames in `Ready` get no answer and do not end the contract.
#[tokio::test]
async fn test_damaged_frames_keep_contract() {
    use crate::Contract;

    let mut policy_engine = Source::new(DummyDriver::new(), DummySourceDevice, false);
    skip_to_ready(&mut policy_engine).await;

    for damaged in [
        &[0x57, 0x86][..],
        // `Extended_Control` without data and with one byte, chunked and not.
        &[0x90, 0x90, 0x00, 0x00],
        &[0x90, 0x90, 0x01, 0x00, 0x01],
        &[0x90, 0x90, 0x00, 0x80],
        &[0x90, 0x90, 0x01, 0x80, 0x01],
    ] {
        policy_engine.protocol_layer.driver().inject_received_data(damaged);
    }
    // The engine is still in `Ready` for the next good message.
    simulate_sink_request(&mut policy_engine, 2, false);
    policy_engine.run_step().await.unwrap();

    assert!(matches!(policy_engine.state, State::NegotiateCapability(_)));
    assert!(matches!(policy_engine.contract, Contract::Explicit(_)));
    let good_crc = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
    assert_eq!(good_crc.header.message_id(), 2);
    assert!(!policy_engine.protocol_layer.driver().has_transmitted_data());
}

#[tokio::test]
async fn test_negotiation() {
    let driver = DummyDriver::new();
    let device = DummySourceDevice;
    let mut policy_engine = Source::new(driver, device, false);

    eprintln!("\n<== Starting initial source SPR negotiation test! ==>\n");
    {
        // Instantiated in `SendCapabilities` state (not started from role-swap)
        eprintln!("- Ran Step 0: {0:?}", policy_engine.state);
        assert!(matches!(policy_engine.state, State::Startup { role_swap: false }));

        // `Startup` -> `SendCapabilities`
        run_test_step(&mut policy_engine, &State::SendCapabilities, 1).await;

        // Simulate `GoodCrc`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 0);
        // Request vSafe5V @ highest current
        simulate_sink_request(&mut policy_engine, 1, false);

        // `SendCapabilities` -> Get Request -> `NegotiateCapability`
        policy_engine.run_step().await.unwrap();
        {
            let sent_capabilities =
                Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            assert_eq!(
                sent_capabilities.header.message_type(),
                MessageType::Data(DataMessageType::SourceCapabilities)
            );

            let good_crc =
                Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            assert_eq!(
                good_crc.header.message_type(),
                MessageType::Control(ControlMessageType::GoodCRC)
            );

            eprintln!("- Ran Step 2: {0:?}", policy_engine.state);
            assert!(matches!(policy_engine.state, State::NegotiateCapability(_)));
        }

        // `NegotiateCapability` -> DPM: Accept -> `Transition Supply`
        policy_engine.run_step().await.unwrap();
        eprintln!("- Ran Step 3: {0:?}", policy_engine.state);
        assert!(matches!(policy_engine.state, State::TransitionSupply(_)));

        // Simulate `GoodCrc`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 1);
        // Simulate `GoodCrc`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 2);

        // `TransitionSupply` -> Accept -> PsRdy -> `Ready`
        policy_engine.run_step().await.unwrap();
        {
            while policy_engine.protocol_layer.driver().has_transmitted_data() {
                let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
                eprintln!("- TransitionSupply message: {:?}", msg.header.message_type());
            }

            eprintln!("- Ran Step 4: {0:?}", policy_engine.state);
            assert!(matches!(policy_engine.state, State::Ready));
        }
    }
    eprintln!("\n==> Finished initial source SPR negotiation test! <==\n");

    eprintln!("\n<== Starting source SPR re-negotiation test! ==>\n");
    {
        // Simulate `GoodCrc` to SourceCapabilities
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GetSourceCap, 3);

        // `Ready` -> GetSourceCap Received -> `SendCapabilities`
        run_test_step(&mut policy_engine, &State::SendCapabilities, 1).await;

        // Simulate `GoodCrc`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 3);
        // Request highest power
        simulate_sink_request(&mut policy_engine, 4, true);

        // `SendCapabilities` -> Get Request -> `NegotiateCapability`
        policy_engine.run_step().await.unwrap();
        eprintln!("- Ran Step 2: {0:?}", policy_engine.state);
        assert!(matches!(policy_engine.state, State::NegotiateCapability(_)));

        // `NegotiateCapability` -> Request Can Be Met -> `TransitionSupply`
        policy_engine.run_step().await.unwrap();
        eprintln!("- Ran Step 3: {0:?}", policy_engine.state);
        assert!(matches!(policy_engine.state, State::TransitionSupply(_)));

        // Simulate `GoodCrc`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 4);
        // Simulate `GoodCrc`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 5);

        // `TransitionSupply` -> Accept -> PsRdy -> `Ready`
        run_test_step(&mut policy_engine, &State::Ready, 4).await;

        while policy_engine.protocol_layer.driver().has_transmitted_data() {
            let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            eprintln!("- Re-negotiation test message: {:?}", msg.header.message_type());
        }
    }
    eprintln!("\n==> Finished source SPR re-negotiation test! <==\n");

    eprintln!("\n==> Starting source soft reset - reject test! <==\n");
    {
        // Simulate `SoftReset`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::SoftReset, 6);

        // `Ready` -> Soft Reset received -> `SoftReset`
        run_test_step(&mut policy_engine, &State::SoftReset, 1).await;

        // `GoodCrc` for `Accept`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 0);

        // `SoftReset` -> `SendCapabilities`
        run_test_step(&mut policy_engine, &State::SendCapabilities, 2).await;

        // `GoodCrc` for `SourceCapabilities`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 1);

        // Make an invalid request
        let data = Data::Request(PowerSource::FixedVariableSupply(FixedVariableSupply(0xA000_0000)));
        let header = Header::new_data(
            get_sink_header_template(),
            Counter::new_from_value(CounterType::MessageId, 2),
            DataMessageType::Request,
            1,
        );
        let message = Message::new_with_data(header, data);
        let mut buf = [0u8; MAX_DATA_MESSAGE_SIZE];
        let len = message.to_bytes(&mut buf);
        policy_engine.protocol_layer.driver().inject_received_data(&buf[..len]);

        policy_engine.run_step().await.unwrap();
        eprintln!("- Ran Step 3: {0:?}", policy_engine.state);
        assert!(matches!(policy_engine.state, State::NegotiateCapability(_)));

        // `NegotiateCapability` -> evaluates to reject -> `CapabilityResponse::Reject`
        run_test_step(
            &mut policy_engine,
            &State::CapabilityResponse(CapabilityResponse::Reject),
            4,
        )
        .await;

        // `GoodCrc` for `Reject`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 2);

        // `CapabilityResponse::Reject` -> Reject message sent & have a valid contract -> `Ready`
        run_test_step(&mut policy_engine, &State::Ready, 5).await;

        while policy_engine.protocol_layer.driver().has_transmitted_data() {
            let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            eprintln!("- SoftReset-Reject message: {:?}", msg.header.message_type());
        }
    }
    eprintln!("\n==> Finished source soft reset - reject test! <==\n");
}

#[tokio::test]
async fn test_discovery() {
    const MAX_DISCOVERY_ITERS: usize = 52;
    let driver = DummyDriver::new();
    let device = DummySourceDevice;
    let mut policy_engine = Source::new(driver, device, false);

    // HardReset -> Discovery -> Disabled
    eprintln!("\n<== Starting source discovery test! ==>\n");
    {
        eprintln!("- Ran Step 0: {0:?}", policy_engine.state);
        assert!(matches!(policy_engine.state, State::Startup { role_swap: false }));

        // `Startup` -> `SendCapabilities`
        run_test_step(&mut policy_engine, &State::SendCapabilities, 1).await;

        // No `GoodCRC` is injected: every caps transmission exhausts `nRetryCount`
        // and the `SenderResponseTimer` never sees a `Request`.
        //
        // `SendCapabilities` -> Capability Send Failure -> `Discovery`
        run_test_step(&mut policy_engine, &State::Discovery, 2).await;

        let mut discovery_iterations = 0;
        loop {
            if !matches!(policy_engine.state, State::Discovery) {
                break;
            }

            // `Discovery` -> `SendCapabilities`
            policy_engine.run_step().await.unwrap();
            discovery_iterations += 1;

            if discovery_iterations > MAX_DISCOVERY_ITERS {
                break;
            }
            if !matches!(policy_engine.state, State::SendCapabilities) {
                break;
            }

            // `SendCapabilities` -> `Discovery`
            policy_engine.run_step().await.unwrap();
        }
        eprintln!(
            "- Ran Step 3: {0:?}, discovery state iterations = {1:?}",
            policy_engine.state, discovery_iterations
        );
        assert!(matches!(policy_engine.state, State::Disabled));
    }
    eprintln!("\n==> Finished source discovery test! <==\n");
}

/// Take a new policy engine and skip the initial negotation:
/// `Startup -> ... -> Ready`
async fn skip_to_ready<DPM: SourceDpm>(
    policy_engine: &mut Source<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DPM>,
) {
    assert!(matches!(policy_engine.state, State::Startup { role_swap: false }));

    simulate_sink_control_message(policy_engine, ControlMessageType::GoodCRC, 0);
    simulate_sink_request(policy_engine, 1, false);
    simulate_sink_control_message(policy_engine, ControlMessageType::GoodCRC, 1);
    simulate_sink_control_message(policy_engine, ControlMessageType::GoodCRC, 2);

    policy_engine.run_step().await.unwrap(); // `Startup` -> `SendCapabilities`
    policy_engine.run_step().await.unwrap(); // `SendCapabilities` -> Get Request -> `NegotiateCapability`
    policy_engine.run_step().await.unwrap(); // `NegotiateCapability` -> DPM: Accept -> `Transition Supply`
    policy_engine.run_step().await.unwrap(); // `TransitionSupply` -> Accept -> PsRdy -> `Ready`

    // Flush all messages
    while policy_engine.protocol_layer.driver().has_transmitted_data() {
        let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
        eprintln!("- Initial negotiation: {:?}", msg.header.message_type());
    }

    assert!(matches!(policy_engine.state, State::Ready));
}

#[tokio::test]
async fn test_role_swapping() {
    eprintln!("\n<== Starting source power role swap test! ==>\n");
    {
        let driver = DummyDriver::new();
        let device = DummyDualRoleDevice;
        let mut policy_engine = Source::new_dual_role(driver, device, false);
        skip_to_ready(&mut policy_engine).await;

        simulate_sink_control_message(&mut policy_engine, ControlMessageType::PrSwap, 2);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 3); // `GoodCrc` for `Accept`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 4); // `GoodCrc` for `PS_RDY` 3 OR 4??
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::PsRdy, 4);

        // `Ready` -> PR_Swap Message Received -> `DrpSwap(SwapState::Power(PowerRoleSwap::Evaluate))`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Power(PowerRoleSwap::Evaluate)),
            1,
        )
        .await;

        // `PowerRoleSwap::Evaluate` -> DRP Evaluates to `true` -> `PowerRoleSwap::Accept`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Power(PowerRoleSwap::Accept)),
            2,
        )
        .await;

        // `PowerRoleSwap::Accept` -> `Accept` Sent -> `PowerRoleSwap::TransitionToOff`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Power(PowerRoleSwap::TransitionToOff)),
            3,
        )
        .await;

        // `PowerRoleSwap::TransitionToOff` -> DPM turned source off -> `PowerRoleSwap::AssertRd`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Power(PowerRoleSwap::AssertRd)),
            4,
        )
        .await;

        // `PowerRoleSwap::AssertRd` -> DPM asserted Rd -> `PowerRoleSwap::WaitSourceOn`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Power(PowerRoleSwap::WaitSourceOn)),
            5,
        )
        .await;

        // `PowerRoleSwap::WaitSourceOn` -> `PS_RDY` Sent, `PS_RDY` Received -> `PrSwapToSinkStartup`
        run_test_step(&mut policy_engine, &State::PrSwapToSinkStartup, 6).await;

        // Flush all messages
        while policy_engine.protocol_layer.driver().has_transmitted_data() {
            let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            eprintln!("- Power Role Swap Message: {:?}", msg.header.message_type());
        }
    }
    eprintln!("\n==> Finished source power role swap test! <==\n");

    eprintln!("\n<== Starting source fast power role swap test! ==>\n");
    {
        let driver = DummyDriver::new();
        let device = DummyDualRoleDevice;
        let mut policy_engine = Source::new_dual_role(driver, device, false);
        skip_to_ready(&mut policy_engine).await;

        simulate_sink_control_message(&mut policy_engine, ControlMessageType::FrSwap, 2);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 3); // `GoodCrc` for `Accept` 3 OR 4??
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 4); // `GoodCrc` for `PS_RDY` 3 OR 4??
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::PsRdy, 4);

        // `Ready` -> FR_Swap Message Received -> `FastPowerRole::Evaluate`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::FastPower(FastPowerRoleSwap::Evaluate)),
            1,
        )
        .await;

        // `FastPowerRole::Evaluate` -> DPM: Fast Role Swap Signaled -> `FastPowerRole::Accept`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::FastPower(FastPowerRoleSwap::Accept)),
            2,
        )
        .await;

        // `FastPowerRole::Accept` -> `Accept` sent -> `FastPowerRole::TransitionToOff`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::FastPower(FastPowerRoleSwap::TransitionToOff)),
            3,
        )
        .await;

        // `PowerRoleSwap::TransitionToOff` -> DPM turned source off -> `PowerRoleSwap::AssertRd`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::FastPower(FastPowerRoleSwap::AssertRd)),
            4,
        )
        .await;

        // `PowerRoleSwap::AssertRd` -> DPM asserted Rd -> `PowerRoleSwap::WaitSourceOn`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::FastPower(FastPowerRoleSwap::WaitSourceOn)),
            5,
        )
        .await;

        // `PowerRoleSwap::WaitSourceOn` -> `PS_RDY` Sent, `PS_RDY` Received -> `PrSwapToSinkStartup`
        run_test_step(&mut policy_engine, &State::PrSwapToSinkStartup, 6).await;

        // Flush all messages
        while policy_engine.protocol_layer.driver().has_transmitted_data() {
            let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            eprintln!("- Fast Power Role Swap Message: {:?}", msg.header.message_type());
        }
    }

    eprintln!("\n<== Starting source data role swap test! ==>\n");
    {
        let driver = DummyDriver::new();
        let device = DummyDualRoleDevice;
        let mut policy_engine = Source::new_dual_role(driver, device, false);
        skip_to_ready(&mut policy_engine).await;

        simulate_sink_control_message(&mut policy_engine, ControlMessageType::DrSwap, 2);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 3); // `GoodCrc` for `Accept`

        // `Ready` -> DR_Swap Message Received -> `DataRoleSwap::Evaluate`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Data(DataRoleSwap::Evaluate)),
            1,
        )
        .await;

        // `DataRoleSwap::Evaluate` -> DRP: Data Role Swap ok -> `DataRoleSwap::Accept`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Data(DataRoleSwap::Accept)),
            2,
        )
        .await;

        // `DataRoleSwap::Accept` -> `Accept` sent -> `DataRoleSwap::Change`
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Data(DataRoleSwap::Change)),
            3,
        )
        .await;

        // `DataRoleSwap::Change` -> DPM: Port changed data role -> `Ready`
        run_test_step(&mut policy_engine, &State::Ready, 4).await;

        // Flush all messages
        while policy_engine.protocol_layer.driver().has_transmitted_data() {
            let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            eprintln!("- Data Role Swap Message: {:?}", msg.header.message_type());
        }
    }
    eprintln!("\n==> Finished source data role swap test! <==\n");

    eprintln!("\n<== Starting source role swap policy engine rejects test! ==>\n");
    {
        // Test rejects at the policy engine layer (i.e. this is not a dual-role device)
        let driver = DummyDriver::new();
        let device = DummySourceDevice;
        let mut policy_engine = Source::new(driver, device, false);
        skip_to_ready(&mut policy_engine).await;

        simulate_sink_control_message(&mut policy_engine, ControlMessageType::PrSwap, 2);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 3); // `GoodCrc` for `SendNotSupported`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::FrSwap, 3);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 4); // `GoodCrc` for `SendNotSupported`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::DrSwap, 4);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 5); // `GoodCrc` for `SendNotSupported`

        run_test_step(&mut policy_engine, &State::SendNotSupported, 1).await;
        run_test_step(&mut policy_engine, &State::Ready, 2).await;

        run_test_step(&mut policy_engine, &State::SendNotSupported, 3).await;
        run_test_step(&mut policy_engine, &State::Ready, 4).await;

        run_test_step(&mut policy_engine, &State::SendNotSupported, 5).await;
        run_test_step(&mut policy_engine, &State::Ready, 6).await;

        // Flush all messages
        while policy_engine.protocol_layer.driver().has_transmitted_data() {
            let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            eprintln!("- Policy engine swap rejects: {:?}", msg.header.message_type());
        }
    }
    eprintln!("\n<== Finished source role swap rejects test 1! ==>\n");

    eprintln!("\n<== Starting source role swap dpm rejects test! ==>\n");
    {
        // Test rejects at the DPM layer
        let driver = DummyDriver::new();
        let device = DummySourceDevice;
        let mut policy_engine = Source::new_dual_role(driver, device, false);
        skip_to_ready(&mut policy_engine).await;

        simulate_sink_control_message(&mut policy_engine, ControlMessageType::PrSwap, 2);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 3); // `GoodCrc` for `Reject`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::DrSwap, 3);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 4); // `GoodCrc` for `Reject`
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::FrSwap, 5);
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 5); // `GoodCrc` for `HardReset`

        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Power(PowerRoleSwap::Evaluate)),
            1,
        )
        .await;
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Power(PowerRoleSwap::Reject)),
            2,
        )
        .await;
        run_test_step(&mut policy_engine, &State::Ready, 3).await;

        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Data(DataRoleSwap::Evaluate)),
            4,
        )
        .await;
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::Data(DataRoleSwap::Reject)),
            5,
        )
        .await;
        run_test_step(&mut policy_engine, &State::Ready, 6).await;

        // Fast Power swaps are not rejected but instead "panicked" out of. Here, we are testing correct
        // state traversal when the DPM does not detect fast role swap on the CC pins:
        run_test_step(
            &mut policy_engine,
            &State::DrpSwap(SwapState::FastPower(FastPowerRoleSwap::Evaluate)),
            4,
        )
        .await;
        run_test_step(&mut policy_engine, &State::HardReset, 5).await;
        run_test_step(&mut policy_engine, &State::TransitionToDefault, 6).await;
        run_test_step(&mut policy_engine, &State::Startup { role_swap: false }, 7).await;

        // Flush all messages
        while policy_engine.protocol_layer.driver().has_transmitted_data() {
            let msg = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
            eprintln!("- DPM swap evaluation rejects: {:?}", msg.header.message_type());
        }
    }
    eprintln!("\n<== Finished source role swap dpm rejects test! ==>\n");
}

/// A successful PR_Swap handoff must exit the policy engine with `RunResult::SwapToSink` instead of continuing the loop.
#[tokio::test]
async fn test_pr_swap_to_sink_startup_exits() {
    let driver = DummyDriver::new();
    let device = DummySourceDevice;
    let mut policy_engine =
        Source::<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, DummySourceDevice>::new(driver, device, false);

    policy_engine.state = State::PrSwapToSinkStartup;

    let result = policy_engine.run_step().await.unwrap();
    assert!(
        matches!(result, crate::PolicyEngineResult::Exit(crate::RunResult::SwapToSink)),
        "run_step from PrSwapToSinkStartup must yield Exit(SwapToSink), got {:?}",
        result
    );
}

#[tokio::test]
async fn test_detach_exits_and_resets() {
    use usbpd_traits::DriverRxError;

    use crate::RunResult;

    let mut policy_engine: Source<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, _> =
        Source::new(DummyDriver::new(), DummySourceDevice {}, false);
    // The detach arrives while waiting for the GoodCRC of Source_Capabilities.
    policy_engine
        .protocol_layer
        .driver()
        .inject_receive_error(DriverRxError::Detached);

    assert!(matches!(policy_engine.run().await, Ok(RunResult::Detached)));
    assert!(matches!(policy_engine.state, State::Startup { role_swap: false }));
}

mod vdm {
    use usbpd_traits::Sop;

    use super::*;
    use crate::protocol_layer::message::Payload;
    #[cfg(feature = "epr")]
    use crate::source::device_policy_manager::EprDevicePolicyManager;
    use crate::source::device_policy_manager::{DevicePolicyManager, DrpDevicePolicyManager};
    use crate::vdm::{
        PD_SID, VdmCommand, VdmCommandType, VdmDevicePolicyManager, VdmHeader, VdmHeaderStructured, VdmResponse,
        VendorDefined,
    };

    /// A source DPM that NAKs every structured VDM request and records what it saw.
    #[derive(Default)]
    struct VdmSource {
        received: std::vec::Vec<(Sop, VendorDefined)>,
    }

    impl DevicePolicyManager for VdmSource {
        async fn evaluate_request(&mut self, _request: &PowerSource) -> CapabilityResponse {
            CapabilityResponse::Accept
        }

        fn source_capabilities(&mut self) -> SourceCapabilities {
            SourceCapabilities(heapless::Vec::from_slice(get_dummy_source_capabilities().as_slice()).unwrap())
        }
    }
    impl DrpDevicePolicyManager for VdmSource {}
    #[cfg(feature = "epr")]
    impl EprDevicePolicyManager for VdmSource {}
    impl SourceDpm for VdmSource {}

    impl VdmDevicePolicyManager for VdmSource {
        async fn vdm_received(&mut self, sop: Sop, vdm: &VendorDefined) -> VdmResponse {
            self.received.push((sop, vdm.clone()));
            match vdm.structured() {
                Some(header) if header.command_type() == VdmCommandType::InitiatorREQ => {
                    VdmResponse::Reply(VendorDefined::new(
                        VdmHeader::Structured(header.response(VdmCommandType::ResponderNAK)),
                        &[],
                    ))
                }
                _ => VdmResponse::Ignore,
            }
        }
    }

    #[tokio::test]
    async fn test_vdm_request_goes_to_dpm_and_is_answered() {
        let mut policy_engine: Source<DummyDriver<MAX_DATA_MESSAGE_SIZE>, DummyTimer, _> =
            Source::new(DummyDriver::new(), VdmSource::default(), false);
        policy_engine.state = State::Ready;

        let request = VendorDefined::new(
            VdmHeader::Structured(VdmHeaderStructured::new(
                PD_SID,
                VdmCommand::DiscoverSVIDS,
                VdmCommandType::InitiatorREQ,
            )),
            &[],
        );
        let header = Header::new_data(
            get_sink_header_template(),
            Counter::new_from_value(CounterType::MessageId, 5),
            DataMessageType::VendorDefined,
            request.num_objects(),
        );
        let mut buf = [0u8; MAX_DATA_MESSAGE_SIZE];
        let len = Message::new_with_data(header, Data::VendorDefined(request.clone())).to_bytes(&mut buf);
        policy_engine.protocol_layer.driver().inject_received_data(&buf[..len]);

        // `Ready` -> `ReceivedVdm` -> `SendVdm` -> `Ready`
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::ReceivedVdm(Sop::Sop, _)));
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::SendVdm(Sop::Sop, _)));
        simulate_sink_control_message(&mut policy_engine, ControlMessageType::GoodCRC, 0);
        policy_engine.run_step().await.unwrap();
        assert!(matches!(policy_engine.state, State::Ready));
        assert_eq!(policy_engine.device_policy_manager.received, [(Sop::Sop, request)]);

        policy_engine.protocol_layer.driver().probe_transmitted_data(); // GoodCRC
        let reply = Message::from_bytes(&policy_engine.protocol_layer.driver().probe_transmitted_data()).unwrap();
        let Some(Payload::Data(Data::VendorDefined(reply))) = reply.payload else {
            panic!("expected a VDM");
        };
        let header = reply.structured().unwrap();
        assert_eq!(header.command(), VdmCommand::DiscoverSVIDS);
        assert_eq!(header.command_type(), VdmCommandType::ResponderNAK);
    }
}
