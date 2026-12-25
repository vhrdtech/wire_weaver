//! The commands that came in while the medium was busy: messages go to the core by priority (CLT-52), everything
//! else keeps its place.

use std::collections::VecDeque;

use tokio::sync::mpsc;

use super::send_queue::{SendQueue, waiting_priority};
use crate::event_loop::command::Command;

/// Commands taken out of the channel at once. The rest stay there, where a full channel holds the
/// callers back. Those the core took and can't send yet have a limit of their own, `WAITING_MAX` in [super::tx].
const PULLED_MAX: usize = 64;

/// How a command is ordered among the others.
enum Order {
    /// A message: by its priority
    ByPriority(wire_weaver::Priority),
    /// Goes after the messages before it; later messages may pass it
    AfterEarlier,
    /// Goes after the messages before it, nothing passes it
    InPlace,
}

fn order(command: &Command) -> Order {
    match command {
        Command::SendMessage { bytes, .. }
        | Command::SendDetached { bytes, .. }
        | Command::OpenStream { bytes, .. }
        | Command::Forward { bytes, .. } => Order::ByPriority(waiting_priority(bytes)),
        Command::CallerGone | Command::ForwardFlush => Order::AfterEarlier,
        _ => Order::InPlace,
    }
}

/// See the module.
#[derive(Default)]
pub(super) struct CommandQueue {
    messages: SendQueue<Command>,
    /// The commands that aren't messages, each with its place among the messages
    others: VecDeque<(u64, Command)>,
    /// The last of `others` lets nothing pass: no command after it was taken out of the channel
    barrier: bool,
}

impl CommandQueue {
    /// The next command, `None` once every sender is gone and all commands are taken. Cancel-safe: a command
    /// received is in the queue or returned.
    pub(super) async fn next(&mut self, commands: &mut mpsc::Receiver<Command>) -> Option<Command> {
        self.pull(commands);
        if let Some(command) = self.take() {
            return Some(command);
        }
        let command = commands.recv().await?;
        self.add(command);
        self.pull(commands);
        self.take()
    }

    /// The commands taken out of the channel and not given out, for the loop that ends.
    pub(super) fn into_left(mut self) -> impl Iterator<Item = Command> {
        std::iter::from_fn(move || self.take())
    }

    fn pull(&mut self, commands: &mut mpsc::Receiver<Command>) {
        while !self.barrier
            && self.messages.len() + self.others.len() < PULLED_MAX
            && let Ok(command) = commands.try_recv()
        {
            self.add(command);
        }
    }

    fn add(&mut self, command: Command) {
        match order(&command) {
            Order::ByPriority(priority) => return self.messages.push(priority, command),
            Order::AfterEarlier => {}
            Order::InPlace => self.barrier = true,
        }
        let number = self.messages.take_number();
        self.others.push_back((number, command));
    }

    fn take(&mut self) -> Option<Command> {
        let oldest_message = self.messages.oldest_number().unwrap_or(u64::MAX);
        if self
            .others
            .front()
            .is_none_or(|(number, _)| *number > oldest_message)
        {
            return self.messages.pop();
        }
        let (_, command) = self.others.pop_front()?;
        if self.others.is_empty() {
            self.barrier = false;
        }
        Some(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver::Priority;
    use wire_weaver::shrink_wrap::UVlq32Backfill;

    fn message(priority: Priority, n: u8) -> Command {
        let mut bytes = vec![0; UVlq32Backfill::LEN];
        bytes.extend([priority.level() << 5, n]);
        Command::SendMessage {
            bytes,
            done_tx: None,
            trace: None,
        }
    }

    /// A message's number, or the name of another command.
    fn name(command: &Command) -> String {
        match command {
            Command::SendMessage { bytes, .. } => bytes.last().expect("a number").to_string(),
            Command::CallerGone => "gone".into(),
            Command::Ping => "ping".into(),
            Command::ForwardGone { .. } => "forward gone".into(),
            _ => "other".into(),
        }
    }

    async fn all(queue: &mut CommandQueue, commands: &mut mpsc::Receiver<Command>) -> Vec<String> {
        let mut names = vec![];
        while let Some(command) = queue.next(commands).await {
            names.push(name(&command));
        }
        names
    }

    #[tokio::test]
    async fn urgent_messages_pass_the_ones_before_them() {
        let (tx, mut rx) = mpsc::channel(16);
        for (priority, n) in [
            (Priority::NORMAL, 1),
            (Priority::NORMAL, 2),
            (Priority::URGENT, 3),
            (Priority::LOWEST, 4),
            (Priority::NORMAL, 5),
        ] {
            tx.try_send(message(priority, n)).unwrap();
        }
        drop(tx);
        let sent = all(&mut CommandQueue::default(), &mut rx).await;
        assert_eq!(sent, ["3", "1", "2", "5", "4"]);
    }

    /// Nothing passes a command that isn't a message, and it passes nothing.
    #[tokio::test]
    async fn other_commands_keep_their_place() {
        let (tx, mut rx) = mpsc::channel(16);
        tx.try_send(message(Priority::LOWEST, 1)).unwrap();
        tx.try_send(message(Priority::NORMAL, 2)).unwrap();
        tx.try_send(Command::Ping).unwrap();
        tx.try_send(message(Priority::URGENT, 3)).unwrap();
        drop(tx);
        let sent = all(&mut CommandQueue::default(), &mut rx).await;
        assert_eq!(sent, ["2", "1", "ping", "3"]);
    }

    /// What a gone program asked for reaches the core before the news, and an urgent request after it can't pass it.
    #[tokio::test]
    async fn a_gone_program_keeps_its_place() {
        let (tx, mut rx) = mpsc::channel(16);
        tx.try_send(message(Priority::LOWEST, 1)).unwrap();
        tx.try_send(Command::ForwardGone { tags: 0..=9 }).unwrap();
        tx.try_send(message(Priority::URGENT, 2)).unwrap();
        drop(tx);
        let sent = all(&mut CommandQueue::default(), &mut rx).await;
        assert_eq!(sent, ["1", "forward gone", "2"]);
    }

    /// A caller that gave up is looked for once its request went out, and holds no urgent message back.
    #[tokio::test]
    async fn an_urgent_message_passes_a_mark() {
        let (tx, mut rx) = mpsc::channel(16);
        tx.try_send(message(Priority::NORMAL, 1)).unwrap();
        tx.try_send(Command::CallerGone).unwrap();
        tx.try_send(message(Priority::URGENT, 2)).unwrap();
        tx.try_send(message(Priority::NORMAL, 3)).unwrap();
        drop(tx);
        let sent = all(&mut CommandQueue::default(), &mut rx).await;
        assert_eq!(sent, ["2", "1", "gone", "3"]);
    }

    #[tokio::test]
    async fn what_the_loop_did_not_take_is_left() {
        let (tx, mut rx) = mpsc::channel(16);
        for n in 1..=3 {
            tx.try_send(message(Priority::NORMAL, n)).unwrap();
        }
        tx.try_send(Command::Ping).unwrap();
        tx.try_send(message(Priority::NORMAL, 4)).unwrap();
        let mut queue = CommandQueue::default();
        let first = queue.next(&mut rx).await.unwrap();
        assert_eq!(name(&first), "1");
        let left: Vec<String> = queue.into_left().map(|command| name(&command)).collect();
        assert_eq!(left, ["2", "3", "ping"]);
        // behind the ping: never taken out of the channel
        assert_eq!(name(&rx.try_recv().unwrap()), "4");
    }
}
