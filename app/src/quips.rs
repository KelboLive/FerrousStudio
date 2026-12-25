//! What Eric says. He is dry, on the person's side, a little vain about his headset, and never
//! mean: the joke is on the settings, on computers or on him.
//!
//! A line may not state a number or a setting: it is chosen by topic only, so it would be wrong for
//! somebody. The plain explanation under it has the facts.

/// Each topic's lines. Every rule in [`crate::helper`] has one.
pub const LINES: &[(&str, &[&str])] = &[
    (
        "destination",
        &[
            "No key, no stream. Even I can't improvise a destination.",
            "The internet is big, but it still needs an address, chief.",
            "I'm all dressed up with nowhere to stream.",
            "We could go live to nobody. Very exclusive. Or add a key.",
            "Every great stream starts with a long, ugly password. Paste it in!",
        ],
    ),
    (
        "server",
        &[
            "I knocked on the stream server's door. Nobody answered.",
            "The server and I aren't on speaking terms right now.",
            "I waved at the server. It didn't wave back. Rude.",
            "Somewhere between here and there, the internet took a nap.",
        ],
    ),
    (
        "key-space",
        &[
            "That key has spaces in it. It's a key, not a poem.",
            "Stream keys don't breathe. Trim the spaces, please.",
            "A sneaky little space came along with that key. I saw it.",
            "Copy, paste, and one stowaway. Let's show the space out.",
        ],
    ),
    (
        "scene-empty",
        &[
            "A blank canvas is art. A blank stream is a help ticket.",
            "Nothing in this scene. Bold. Minimalist. Please add something.",
            "I've stared at this scene for ages. It's not a magic eye picture.",
            "I'd put myself in the scene, but I don't have the rights.",
            "It's very peaceful in here. Too peaceful.",
        ],
    ),
    (
        "scene-hidden",
        &[
            "Everything is hidden. If this is a magic trick, I'm impressed.",
            "All the eyes are closed. Let's wake one up.",
            "You have sources! They're just very shy.",
            "Hide and seek is over. The sources won.",
        ],
    ),
    (
        "scene-unavailable",
        &[
            "Your display capture ghosted us. Check the monitor.",
            "That capture isn't answering. It may have moved to another screen.",
            "One monitor has left the building.",
            "I looked for that screen. I found dust and a cable.",
        ],
    ),
    (
        "ffmpeg",
        &[
            "No FFmpeg, no video. I can wave, but I'm not a codec.",
            "The bit that makes the video is missing. Small detail!",
            "I looked everywhere for FFmpeg. Even behind the taskbar.",
            "I offered to draw every frame by hand. They said find FFmpeg.",
        ],
    ),
    (
        "encoder",
        &[
            "That encoder failed its audition. The understudy is warming up.",
            "Hardware asked, software delivered. My circuits are embarrassed.",
            "I gave that encoder one job. One.",
            "The encoder and I had a talk. It cried. Pick another one?",
            "Good news: I found the problem. Bad news: it's the encoder.",
        ],
    ),
    (
        "twitch-codec",
        &[
            "Twitch speaks H.264. This is a different dialect.",
            "Lovely codec. Wrong party.",
            "Twitch will look at that format and quietly close the door.",
            "You brought fancy cheese to a pizza place.",
        ],
    ),
    (
        "bitrate-low",
        &[
            "At this bitrate, fast motion turns into modern art.",
            "The bitrate is on a diet. The picture is paying for it.",
            "Your viewers will see pixels. Big ones. Individually.",
            "I've seen potatoes with a higher bitrate. Friendly potatoes.",
            "Feed the bitrate a little. It's looking thin.",
        ],
    ),
    (
        "bitrate-high",
        &[
            "Twitch will take one look at that number and faint.",
            "I admire the ambition. The server won't.",
            "That's a fire hose. They asked for a garden hose.",
            "More isn't always more. I know. It hurts me too.",
        ],
    ),
    (
        "4k-software",
        &[
            "4K in software: your processor has entered its villain arc.",
            "Your processor asked me to ask you to reconsider.",
            "I can hear the fans from in here. And I'm wearing a headset.",
            "That's a marathon. Your processor trained for a sprint.",
        ],
    ),
    (
        "audio-muted",
        &[
            "Silence is golden. Streaming silence is just awkward.",
            "Everything is muted. Are we doing mime today?",
            "Your viewers will learn to lip-read. Eventually.",
            "I took my headset off to check. Nope, it's really that quiet.",
        ],
    ),
    (
        "audio-unrouted",
        &[
            "That audio track is a lonely place. Nothing goes there.",
            "You picked a track nobody feeds. It's very quiet.",
            "I listened to that track. I think I heard a cricket.",
            "All your sound took the other bus.",
        ],
    ),
    (
        "canvas-scale",
        &[
            "You're drawing one size and sending another. My neck hurts.",
            "A bit of stretching every frame. Yoga for pixels.",
            "The picture shrinks in the wash. Softer, too.",
            "It works! It's just wearing somebody else's jacket.",
        ],
    ),
    (
        "fps-high",
        &[
            "Some of those frames aren't on the guest list.",
            "The extra frames are just doing cardio.",
            "So smooth. Such a shame the service won't show it.",
            "You're serving more frames than anyone ordered.",
        ],
    ),
    (
        "keyframe",
        &[
            "Keyframes that far apart? New viewers get the mosaic tour.",
            "Two seconds is the polite interval, chief.",
            "New viewers will wait at the door a while with this one.",
            "Keyframes are like coffee breaks. Regular ones keep things going.",
        ],
    ),
    (
        "vertical-off",
        &[
            "A vertical stream with no vertical canvas. Landscape in a trench coat.",
            "You want tall, but packed wide. Bold tailoring.",
            "Turn your head sideways. See? Now let's do it properly.",
            "Phones are tall. This canvas is not. You see where I'm going.",
        ],
    ),
    (
        "record-same",
        &[
            "Recording the stream copy is a photocopy of a photocopy.",
            "Your recording deserves better than hand-me-down pixels.",
            "Future you is editing this. Future you would like more quality.",
            "It'll work. It'll just look like the stream did.",
        ],
    ),
    (
        "replay-headroom",
        &[
            "Replay on top of a big stream. Your encoder is doing calf raises.",
            "Two encoders, one machine. I hope they like sharing.",
            "Instant replay is great. Instant stutter, less so.",
            "Your encoder is juggling. It's good, but it's sweating.",
        ],
    ),
    (
        "no-hotkeys",
        &[
            "F9 through F12 land in an empty room.",
            "You have a whole keyboard and it isn't doing a thing.",
            "Your keys are bored. I checked with them.",
            "Alt-tabbing mid-fight to press a button? Brave.",
            "One key to go live. Think how cool you'd look.",
        ],
    ),
    (
        "disk",
        &[
            "Your disk is packed. I had to stand sideways to get in.",
            "Recordings need room. Your disk has a different plan.",
            "Time to delete something. Not me, though.",
        ],
    ),
    (
        "mic",
        &[
            "I'm listening. Really hard. I hear nothing.",
            "Say something! Anything! I'll laugh, I promise.",
            "Either your mic is off or you're very good at hiding.",
            "Tap tap. Is this thing on? No. No, it isn't.",
        ],
    ),
    (
        "canvas",
        &[
            "I looked at the canvas. The canvas looked at nothing.",
            "The picture hasn't shown up for work yet.",
            "All frame, no painting.",
        ],
    ),
    (
        "port",
        &[
            "Somebody is already sitting in our seat.",
            "That port is taken. There are thousands more, luckily.",
            "Two programs, one port. Awkward.",
        ],
    ),
    (
        "checking",
        &[
            "Poking things. Gently.",
            "Hold on, putting on my serious headset.",
            "Kicking the tires. They're very nice tires.",
            "One second. I'm being thorough. It's sort of my thing.",
        ],
    ),
    (
        "all-clear",
        &[
            "Everything looks right. Go be brilliant!",
            "Not one problem. I'm almost disappointed.",
            "All green. I'd high-five you, but these hands float.",
            "Perfect score. I'm putting this on the fridge.",
            "Nothing to fix. I'll just stand here and look good.",
            "You're ready. I'll be your biggest fan. Smallest, too.",
        ],
    ),
    (
        "hello",
        &[
            "Hi! I'm Eric. I check things so you don't have to.",
            "Oh, hello! You found the button. It's me. I'm the button.",
            "Eric, at your service. Headset on, ready to go.",
            "Boop received. Morale is up.",
        ],
    ),
    (
        "poke",
        &[
            "Hehe. That tickles.",
            "Careful, this shell is freshly polished.",
            "Yes? I was busy looking helpful.",
            "Fun fact: my headset isn't plugged into anything.",
            "I don't blink because I have to. I do it for you.",
            "My favorite color is whatever your theme is.",
            "I'd say drink some water. I can't. You can.",
            "Do people really talk to you for hours? Nice job!",
            "I practiced my wave all morning. Did you see it?",
            "I count frames to fall asleep.",
        ],
    ),
    (
        "poked-a-lot",
        &[
            "Okay! Okay! I'm awake!",
            "The world is spinning. Is it me or the canvas?",
            "This is going in my report.",
            "You know there's a whole app here, right?",
            "I'm a professional. I'm a professional. I'm a prof... hehe.",
        ],
    ),
    (
        "woken",
        &[
            "Hm? I wasn't asleep. I was buffering.",
            "Five more minutes... oh! Hi!",
            "I was resting my pixels.",
            "I dreamed the bitrate was infinite. It was beautiful.",
        ],
    ),
];

/// `topic`'s line for the `turn`th time he talks about it: the next one each time, so he goes
/// through all he has before he repeats himself. `None` when he has nothing to say about it.
pub fn line(topic: &str, turn: u32) -> Option<&'static str> {
    let (_, lines) = LINES.iter().find(|(t, _)| *t == topic)?;
    lines.get(turn as usize % lines.len().max(1)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn he_says_everything_once_before_repeating() {
        for (topic, lines) in LINES {
            assert!(lines.len() >= 3, "{topic} gets old quickly");
            let mut said: Vec<_> = (7..7 + lines.len() as u32)
                .map(|turn| line(topic, turn).unwrap())
                .collect();
            said.sort_unstable();
            said.dedup();
            assert_eq!(said.len(), lines.len(), "{topic} repeats a line");
        }
        assert_eq!(line("not-a-topic", 0), None);
    }

    #[test]
    fn lines_are_short_and_state_no_numbers() {
        for (topic, lines) in LINES {
            for l in *lines {
                assert!(l.chars().count() <= 75, "{topic}: too long: {l}");
                // Names with a digit in them are fine; an amount would be wrong for somebody.
                let rest = ["H.264", "4K", "F9", "F12"]
                    .iter()
                    .fold(l.to_string(), |s, name| s.replace(name, ""));
                assert!(!rest.contains(|c: char| c.is_ascii_digit()), "{topic}: {l}");
            }
        }
    }
}
