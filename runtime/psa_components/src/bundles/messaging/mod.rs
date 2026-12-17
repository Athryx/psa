//! Agent-to-agent messaging: the session-shared coordinator and the bundles
//! that send messages through it.
pub(crate) mod board;
mod coordinator;
mod direct_messages;
mod message_board;

pub(crate) use coordinator::CoordinatorRuntime;
pub use coordinator::SessionMessaging;
pub use direct_messages::DirectMessagesBundle;
pub use message_board::MessageBoardBundle;
