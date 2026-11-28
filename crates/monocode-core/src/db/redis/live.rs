//! Live streams on connections of their own: Pub/Sub (`PSUBSCRIBE`) and
//! `MONITOR`. Each runs as a task on the database runtime and sends what it
//! receives to a channel; dropping the [`Live`] handle stops it and closes
//! the connection.

use super::{DbError, RedisConnection};
use crate::db::runtime::runtime;
use futures_util::StreamExt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    /// Subscribed or monitoring: the stream is open.
    Started,
    Message {
        channel: String,
        /// The pattern that matched, for pattern subscriptions.
        pattern: Option<String>,
        payload: Vec<u8>,
    },
    /// One `MONITOR` line: `1732790000.123456 [0 127.0.0.1:5000] "GET" "k"`.
    Command(String),
    Error(String),
    Ended,
}

/// A running stream; dropping it stops the task.
pub struct Live {
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl RedisConnection {
    fn client(&self) -> Result<::redis::Client, DbError> {
        let info = self
            .base
            .clone()
            .set_redis_settings(self.settings.clone().set_db(self.default_db));
        ::redis::Client::open(info).map_err(|e| DbError::plain(e.to_string()))
    }

    /// Subscribes to `patterns` (glob patterns; a plain name matches
    /// itself) and sends every message to `events`.
    pub fn subscribe(
        &self,
        patterns: Vec<String>,
        events: async_channel::Sender<LiveEvent>,
    ) -> Result<Live, DbError> {
        let client = self.client()?;
        let task = runtime().spawn(async move {
            let run = async {
                let mut pubsub = client.get_async_pubsub().await?;
                for pattern in &patterns {
                    pubsub.psubscribe(pattern).await?;
                }
                let _ = events.send(LiveEvent::Started).await;
                let mut messages = pubsub.into_on_message();
                while let Some(message) = messages.next().await {
                    let pattern = message
                        .from_pattern()
                        .then(|| message.get_pattern::<String>().ok())
                        .flatten();
                    let event = LiveEvent::Message {
                        channel: message.get_channel_name().to_owned(),
                        pattern,
                        payload: message.get_payload_bytes().to_vec(),
                    };
                    if events.send(event).await.is_err() {
                        break;
                    }
                }
                Ok::<_, ::redis::RedisError>(())
            };
            if let Err(e) = run.await {
                let _ = events.send(LiveEvent::Error(e.to_string())).await;
            }
            let _ = events.send(LiveEvent::Ended).await;
        });
        Ok(Live { task })
    }

    /// Runs `MONITOR` and sends every command the server receives.
    pub fn monitor(&self, events: async_channel::Sender<LiveEvent>) -> Result<Live, DbError> {
        let client = self.client()?;
        let task = runtime().spawn(async move {
            let run = async {
                let monitor = client.get_async_monitor().await?;
                let _ = events.send(LiveEvent::Started).await;
                let mut lines = monitor.into_on_message::<String>();
                while let Some(line) = lines.next().await {
                    if events.send(LiveEvent::Command(line)).await.is_err() {
                        break;
                    }
                }
                Ok::<_, ::redis::RedisError>(())
            };
            if let Err(e) = run.await {
                let _ = events.send(LiveEvent::Error(e.to_string())).await;
            }
            let _ = events.send(LiveEvent::Ended).await;
        });
        Ok(Live { task })
    }
}
