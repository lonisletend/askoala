use std::sync::{
    Arc, Mutex,
    mpsc::{RecvTimeoutError, SyncSender, sync_channel},
};

use askoala_core::CommandRequest;
use futures::channel::mpsc::{Receiver, Sender, channel};

use crate::REQUEST_TIMEOUT;

const QUEUE_CAPACITY: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CommandResponse {
    pub accepted: bool,
    pub state: String,
    pub message: String,
}

impl CommandResponse {
    pub(crate) fn accepted(state: impl Into<String>) -> Self {
        Self {
            accepted: true,
            state: state.into(),
            message: String::new(),
        }
    }

    pub(crate) fn rejected(message: impl Into<String>) -> Self {
        Self {
            accepted: false,
            state: "rejected".to_owned(),
            message: message.into(),
        }
    }

    pub(crate) fn restart_required(message: impl Into<String>) -> Self {
        Self {
            accepted: false,
            state: "restart-required".to_owned(),
            message: message.into(),
        }
    }
}

pub(crate) struct CommandEnvelope {
    pub request: CommandRequest,
    /// When the D-Bus call arrived, for latency logs.
    pub received: std::time::Instant,
    response: SyncSender<CommandResponse>,
}

impl CommandEnvelope {
    pub fn respond(self, response: CommandResponse) {
        let _ = self.response.send(response);
    }
}

/// Everything the GPUI thread reacts to, in arrival order.
pub(crate) enum DaemonEvent {
    Command(CommandEnvelope),
    /// The GNOME extension (re)acquired its bus name.
    ExtensionAppeared,
    /// Plugins were installed, removed or changed state.
    PluginsChanged,
    /// The active theme changed; open windows redraw.
    ThemeChanged,
    /// `config.toml` changed through the settings command.
    ConfigChanged,
    /// Quit; the GNOME extension or D-Bus activation starts a new daemon.
    Restart,
}

/// Bounded queue from D-Bus and platform threads to the GPUI thread. The GPUI
/// side awaits the receiver, so an idle daemon never wakes up.
#[derive(Clone)]
pub(crate) struct CommandBroker {
    sender: Arc<Mutex<Sender<DaemonEvent>>>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum BrokerError {
    #[error("application command queue is full")]
    Full,
    #[error("application command queue is unavailable")]
    Unavailable,
    #[error("application command timed out")]
    Timeout,
}

impl CommandBroker {
    pub fn new() -> (Self, Receiver<DaemonEvent>) {
        let (sender, receiver) = channel(QUEUE_CAPACITY);
        (
            Self {
                sender: Arc::new(Mutex::new(sender)),
            },
            receiver,
        )
    }

    /// Queues a platform event; dropped when the queue is full or closed.
    pub fn notify(&self, event: DaemonEvent) {
        if let Ok(mut sender) = self.sender.lock() {
            let _ = sender.try_send(event);
        }
    }

    pub fn dispatch(&self, request: CommandRequest) -> Result<CommandResponse, BrokerError> {
        let (response_sender, response_receiver) = sync_channel(1);
        let event = DaemonEvent::Command(CommandEnvelope {
            request,
            received: std::time::Instant::now(),
            response: response_sender,
        });
        self.sender
            .lock()
            .map_err(|_| BrokerError::Unavailable)?
            .try_send(event)
            .map_err(|error| {
                if error.is_full() {
                    BrokerError::Full
                } else {
                    BrokerError::Unavailable
                }
            })?;
        response_receiver
            .recv_timeout(REQUEST_TIMEOUT)
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => BrokerError::Timeout,
                RecvTimeoutError::Disconnected => BrokerError::Unavailable,
            })
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use futures::{StreamExt, executor::block_on};

    use super::*;

    #[test]
    fn correlates_each_response_with_its_request() {
        let (broker, mut receiver) = CommandBroker::new();
        let worker = thread::spawn(move || {
            let Some(DaemonEvent::Command(command)) = block_on(receiver.next()) else {
                panic!("expected a command");
            };
            assert_eq!(command.request, CommandRequest::hide());
            command.respond(CommandResponse::accepted("hidden"));
        });

        let response = broker.dispatch(CommandRequest::hide()).unwrap();
        assert_eq!(response.state, "hidden");
        worker.join().unwrap();
    }

    #[test]
    fn rejects_requests_when_the_bounded_queue_is_full() {
        let (broker, _receiver) = CommandBroker::new();
        // Fill the channel, including the per-sender slot futures reserves.
        while broker
            .sender
            .lock()
            .unwrap()
            .try_send(DaemonEvent::ExtensionAppeared)
            .is_ok()
        {}

        assert!(matches!(
            broker.dispatch(CommandRequest::hide()),
            Err(BrokerError::Full)
        ));
    }
}
