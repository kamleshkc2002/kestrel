//! The user-requested network speed test: start and cancel.

use std::rc::Rc;

use kestrel::SpeedTestCommand;

use super::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

/// Starts or cancels the speed test from the Monitoring page, Overview, the
/// command bar, or the command line.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: SpeedTestCommand) {
    let worker = match command {
        SpeedTestCommand::Start => "kestrel-speed-test-start",
        SpeedTestCommand::Cancel => "kestrel-speed-test-cancel",
    };
    controller.request_targeted_operation(
        ControllerOperation::SpeedTest(command),
        worker,
        TargetedPanel::SpeedTest,
    );
}

impl ControllerState {
    pub(crate) fn run_speed_test_operation(&mut self, command: SpeedTestCommand) -> String {
        match command {
            SpeedTestCommand::Start => self
                .runtime
                .start_speed_test()
                .map(|()| "Speed test started".to_owned())
                .unwrap_or_else(|error| error),
            SpeedTestCommand::Cancel => self
                .runtime
                .cancel_speed_test()
                .map(|()| "Speed test cancellation requested".to_owned())
                .unwrap_or_else(|error| error),
        }
    }
}
