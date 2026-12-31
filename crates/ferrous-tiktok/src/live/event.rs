//! What the room connection reports: a compact, already-interpreted view of the TikTok messages.

use prost::Message;

use super::proto;

/// A viewer in the live room.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Viewer {
    pub id: i64,
    /// @handle.
    pub handle: String,
    pub nickname: String,
    /// TikTok's small profile picture; empty when it sent none.
    pub avatar_url: String,
    pub moderator: bool,
    pub subscriber: bool,
    pub follower: bool,
    pub gift_giver: bool,
}

impl Viewer {
    fn from(user: Option<proto::User>, identity: Option<proto::Identity>) -> Self {
        let u = user.unwrap_or_default();
        let i = identity.unwrap_or_default();
        Self {
            id: u.id,
            handle: u.unique_id,
            nickname: u.nickname,
            avatar_url: first_url([u.avatar]),
            moderator: i.moderator,
            subscriber: i.subscriber,
            follower: i.follower,
            gift_giver: i.gift_giver,
        }
    }

    /// The name to show: the nickname, or the @handle when there's none.
    pub fn display(&self) -> &str {
        if self.nickname.trim().is_empty() {
            &self.handle
        } else {
            &self.nickname
        }
    }
}

/// A gift as TikTok describes it: its real name, picture and value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GiftInfo {
    pub id: i32,
    pub name: String,
    /// TikTok's picture of the gift (WebP or PNG).
    pub image_url: String,
    /// Value of one gift, in diamonds (what the streamer receives).
    pub diamonds: u32,
}

/// An interpreted live-room event from the room connection.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Joined the room (it exists and is live).
    Connected {
        room_id: String,
    },
    /// The account isn't live yet; checking again shortly.
    Waiting,
    /// The connection dropped; trying again after `delay_secs`.
    Reconnecting {
        attempt: u32,
        delay_secs: u64,
    },
    /// TikTok refused the connection (e.g. this network or device is blocked for now).
    Blocked(String),
    /// An error that ended this attempt.
    Error(String),
    Chat {
        viewer: Viewer,
        text: String,
    },
    /// A gift. Combo gifts arrive several times while the streak runs (`count` grows); `streak_done`
    /// marks the final message, and only then should totals count it.
    Gift {
        viewer: Viewer,
        gift: GiftInfo,
        count: u32,
        streak_done: bool,
        group_id: u64,
    },
    /// `count` taps by one viewer; `room_total` is the room's running total (when TikTok sends it).
    Like {
        viewer: Viewer,
        count: u32,
        room_total: u64,
    },
    Join {
        viewer: Viewer,
    },
    Follow {
        viewer: Viewer,
    },
    Share {
        viewer: Viewer,
    },
    Viewers {
        now: u64,
        total: u64,
    },
    /// TikTok ended the LIVE.
    LiveEnded,
}

/// The first address that can be fetched, from the first picture that has one.
fn first_url<const N: usize>(images: [Option<proto::Image>; N]) -> String {
    images
        .into_iter()
        .flatten()
        .flat_map(|i| i.urls)
        .find(|u| u.starts_with("https://"))
        .unwrap_or_default()
}

/// Decodes one room message into events (none for the many types Ferrous Studio doesn't use).
pub fn decode(method: &str, payload: &[u8]) -> Option<Event> {
    let ev = match method {
        "WebcastChatMessage" => {
            let m = proto::Chat::decode(payload).ok()?;
            Event::Chat {
                viewer: Viewer::from(m.user, m.identity),
                text: m.comment,
            }
        }
        "WebcastGiftMessage" => {
            let m = proto::Gift::decode(payload).ok()?;
            let d = m.details.unwrap_or_default();
            // Gift type 1 = streakable (combo); others are one-off and complete at once.
            let combo = d.gift_type == 1;
            let image_url = first_url([d.image, d.icon]);
            Event::Gift {
                viewer: Viewer::from(m.user, None),
                gift: GiftInfo {
                    id: m.gift_id,
                    name: d.name,
                    image_url,
                    diamonds: d.diamonds.max(0) as u32,
                },
                count: m.repeat_count.max(1) as u32,
                streak_done: !combo || m.repeat_end == 1,
                group_id: m.group_id,
            }
        }
        "WebcastLikeMessage" => {
            let m = proto::Like::decode(payload).ok()?;
            Event::Like {
                viewer: Viewer::from(m.user, None),
                count: m.count.max(0) as u32,
                room_total: m.total.max(0) as u64,
            }
        }
        "WebcastMemberMessage" => {
            let m = proto::Member::decode(payload).ok()?;
            if m.action != 1 {
                return None;
            }
            Event::Join {
                viewer: Viewer::from(m.user, None),
            }
        }
        "WebcastSocialMessage" => {
            let m = proto::Social::decode(payload).ok()?;
            let viewer = Viewer::from(m.user, None);
            match m.action {
                1 => Event::Follow { viewer },
                2..=5 => Event::Share { viewer },
                _ => return None,
            }
        }
        "WebcastRoomUserSeqMessage" => {
            let m = proto::RoomUserSeq::decode(payload).ok()?;
            Event::Viewers {
                now: m.viewers.max(0) as u64,
                total: m.total_viewers.max(0) as u64,
            }
        }
        "WebcastControlMessage" => {
            let m = proto::Control::decode(payload).ok()?;
            if m.action != 3 {
                return None;
            }
            Event::LiveEnded
        }
        _ => return None,
    };
    Some(ev)
}
