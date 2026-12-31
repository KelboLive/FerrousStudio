//! The TikTok LIVE ("webcast") wire messages Ferrous Studio reads. Only the fields we use are
//! declared: protobuf skips the rest, which keeps decoding small and fast. Field numbers follow
//! PirateTok/live-rs (0BSD).

use prost::Message;

/// The outer WebSocket frame.
#[derive(Clone, PartialEq, Message)]
pub struct PushFrame {
    #[prost(int64, tag = "2")]
    pub log_id: i64,
    #[prost(string, tag = "6")]
    pub payload_encoding: String,
    #[prost(string, tag = "7")]
    pub payload_type: String,
    #[prost(bytes = "vec", tag = "8")]
    pub payload: Vec<u8>,
}

/// Keepalive message for a room.
#[derive(Clone, PartialEq, Message)]
pub struct Heartbeat {
    #[prost(uint64, tag = "1")]
    pub room_id: u64,
}

/// Request to enter a live room.
#[derive(Clone, PartialEq, Message)]
pub struct EnterRoom {
    #[prost(int64, tag = "1")]
    pub room_id: i64,
    #[prost(int64, tag = "4")]
    pub live_id: i64,
    #[prost(string, tag = "5")]
    pub identity: String,
    #[prost(string, tag = "9")]
    pub filter_welcome_msg: String,
}

/// A batch of room messages (inside a "msg" frame, often gzipped).
#[derive(Clone, PartialEq, Message)]
pub struct Response {
    #[prost(message, repeated, tag = "1")]
    pub messages: Vec<Envelope>,
    #[prost(string, tag = "5")]
    pub internal_ext: String,
    #[prost(bool, tag = "9")]
    pub needs_ack: bool,
}

/// A method plus its protobuf payload.
#[derive(Clone, PartialEq, Message)]
pub struct Envelope {
    #[prost(string, tag = "1")]
    pub method: String,
    #[prost(bytes = "vec", tag = "2")]
    pub payload: Vec<u8>,
}

/// A TikTok user as sent on the wire.
#[derive(Clone, PartialEq, Message)]
pub struct User {
    #[prost(int64, tag = "1")]
    pub id: i64,
    #[prost(string, tag = "3")]
    pub nickname: String,
    /// The profile picture, small.
    #[prost(message, optional, tag = "9")]
    pub avatar: Option<Image>,
    #[prost(string, tag = "38")]
    pub unique_id: String,
}

/// How a chatter relates to the streamer.
#[derive(Clone, PartialEq, Message)]
pub struct Identity {
    #[prost(bool, tag = "1")]
    pub gift_giver: bool,
    #[prost(bool, tag = "2")]
    pub subscriber: bool,
    #[prost(bool, tag = "4")]
    pub follower: bool,
    #[prost(bool, tag = "5")]
    pub moderator: bool,
}

/// A chat message from the room.
#[derive(Clone, PartialEq, Message)]
pub struct Chat {
    #[prost(message, optional, tag = "2")]
    pub user: Option<User>,
    #[prost(string, tag = "3")]
    pub comment: String,
    #[prost(message, optional, tag = "18")]
    pub identity: Option<Identity>,
}

/// A like event from the room.
#[derive(Clone, PartialEq, Message)]
pub struct Like {
    #[prost(int32, tag = "2")]
    pub count: i32,
    #[prost(int64, tag = "3")]
    pub total: i64,
    #[prost(message, optional, tag = "5")]
    pub user: Option<User>,
}

/// Image URLs (avatar, gift panel picture).
#[derive(Clone, PartialEq, Message)]
pub struct Image {
    #[prost(string, repeated, tag = "1")]
    pub urls: Vec<String>,
}

/// Details of a gift: picture, icon and diamond value.
#[derive(Clone, PartialEq, Message)]
pub struct GiftDetails {
    /// The gift's picture as shown in TikTok's gift panel.
    #[prost(message, optional, tag = "1")]
    pub image: Option<Image>,
    /// A smaller icon, when the panel picture is missing.
    #[prost(message, optional, tag = "21")]
    pub icon: Option<Image>,
    #[prost(int32, tag = "11")]
    pub gift_type: i32,
    #[prost(int32, tag = "12")]
    pub diamonds: i32,
    #[prost(string, tag = "16")]
    pub name: String,
}

/// A gift sent in the room.
#[derive(Clone, PartialEq, Message)]
pub struct Gift {
    #[prost(int32, tag = "2")]
    pub gift_id: i32,
    #[prost(int32, tag = "5")]
    pub repeat_count: i32,
    #[prost(message, optional, tag = "7")]
    pub user: Option<User>,
    #[prost(int32, tag = "9")]
    pub repeat_end: i32,
    #[prost(uint64, tag = "11")]
    pub group_id: u64,
    #[prost(message, optional, tag = "15")]
    pub details: Option<GiftDetails>,
}

/// A member joining or leaving the room.
#[derive(Clone, PartialEq, Message)]
pub struct Member {
    #[prost(message, optional, tag = "2")]
    pub user: Option<User>,
    #[prost(int32, tag = "10")]
    pub action: i32,
}

/// A social action (follow, share) in the room.
#[derive(Clone, PartialEq, Message)]
pub struct Social {
    #[prost(message, optional, tag = "2")]
    pub user: Option<User>,
    #[prost(int64, tag = "4")]
    pub action: i64,
}

/// Viewer counts for the room.
#[derive(Clone, PartialEq, Message)]
pub struct RoomUserSeq {
    #[prost(int64, tag = "3")]
    pub viewers: i64,
    #[prost(int64, tag = "7")]
    pub total_viewers: i64,
}

/// A room control action.
#[derive(Clone, PartialEq, Message)]
pub struct Control {
    #[prost(int32, tag = "2")]
    pub action: i32,
}
