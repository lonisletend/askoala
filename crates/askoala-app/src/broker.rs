use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};

use askoala_core::CommandRequest;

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
    response: SyncSender<CommandResponse>,
}

impl CommandEnvelope {
    pub fn respond(self, response: CommandResponse) {
        let _ = self.response.send(response);
    }
}

#[derive(Clone)]
pub(crate) struct CommandBroker {
    sender: SyncSender<CommandEnvelope>,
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
    pub fn new() -> (Self, Receiver<CommandEnvelope>) {
        let (sender, receiver) = sync_channel(QUEUE_CAPACITY);
        (Self { sender }, receiver)
    }

    pub fn dispatch(&self, request: CommandRequest) -> Result<CommandResponse, BrokerError> {
        let (response_sender, response_receiver) = sync_channel(1);
        self.sender
            .try_send(CommandEnvelope {
                request,
                response: response_sender,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => BrokerError::Full,
                TrySendError::Disconnected(_) => BrokerError::Unavailable,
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

    use super::*;

    #[test]
    fn correlates_each_response_with_its_request() {
        let (broker, receiver) = CommandBroker::new();
        let worker = thread::spawn(move || {
            let command = receiver.recv().unwrap();
            assert_eq!(command.request, CommandRequest::hide());
            command.respond(CommandResponse::accepted("exiting"));
        });

        let response = broker.dispatch(CommandRequest::hide()).unwrap();
        assert_eq!(response.state, "exiting");
        worker.join().unwrap();
    }

    #[test]
    fn rejects_requests_when_the_bounded_queue_is_full() {
        let (broker, _receiver) = CommandBroker::new();
        for _ in 0..QUEUE_CAPACITY {
            let (response, _unused_receiver) = sync_channel(1);
            broker
                .sender
                .try_send(CommandEnvelope {
                    request: CommandRequest::hide(),
                    response,
                })
                .unwrap();
        }

        assert!(matches!(
            broker.dispatch(CommandRequest::hide()),
            Err(BrokerError::Full)
        ));
    }
}
