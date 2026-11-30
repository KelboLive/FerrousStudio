use super::*;

/// Picks the container for a live URL.
pub fn stream_muxer(url: &str) -> &'static str {
    let u = url.to_ascii_lowercase();
    if u.starts_with("srt://") || u.starts_with("udp://") {
        "mpegts"
    } else if u.starts_with("http://") || u.starts_with("https://") {
        "whip"
    } else {
        "flv"
    }
}

/// Joins a server and stream key the way services expect.
pub fn stream_url(server: &str, key: &str) -> String {
    let server = server.trim();
    let key = key.trim();
    if key.is_empty() {
        server.to_string()
    } else if server.to_ascii_lowercase().starts_with("srt://") {
        let sep = if server.contains('?') { '&' } else { '?' };
        format!("{server}{sep}streamid={key}")
    } else {
        format!("{}/{}", server.trim_end_matches('/'), key)
    }
}

fn tqs(supported: bool) -> &'static [&'static str] {
    if supported {
        &["-thread_queue_size", "1024"]
    } else {
        &[]
    }
}

/// Full FFmpeg argument list (without the program name).
pub fn build_args(cfg: &OutputConfig, audio_ports: &[u16]) -> Vec<String> {
    build_args_for(cfg, audio_ports, None)
}

/// [`build_args`]; with `encoded` (an FFmpeg input format: `h264`, `hevc` or `obu` for AV1), the
/// video arrives already compressed by Ferrous's own GPU encoder and FFmpeg only muxes it
/// (`-c:v copy`), the way OBS hands its encoder output to the muxer.
pub fn build_args_for(cfg: &OutputConfig, audio_ports: &[u16], encoded: Option<&str>) -> Vec<String> {
    // Assume the option is supported; `Output` probes the configured FFmpeg first and calls
    // `build_args_with` with the answer.
    build_args_with(cfg, audio_ports, encoded, true)
}

/// [`build_args_for`] with the `-thread_queue_size` decision passed in, so tests can cover both
/// answers without depending on whether the FFmpeg on this machine accepts the option.
pub(crate) fn build_args_with(cfg: &OutputConfig, audio_ports: &[u16], encoded: Option<&str>, input_queue: bool) -> Vec<String> {
    let v = &cfg.video;
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));

    push(&["-hide_banner", "-loglevel", "warning", "-stats", "-stats_period", "1", "-nostdin", "-y"]);
    let hw = if encoded.is_some() { None } else { args::hw_upload(&cfg.encoder.encoder) };
    if let Some((global, _)) = &hw {
        a.extend(global.iter().cloned());
    }
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
    // Input 0: raw frames, either the BGRA canvas or, converted by Ferrous,
    // YUV at the output size.
    let fps = v.fps.to_string();
    let converted = effective_conversion(v, &cfg.encoder) == ConversionMode::Ferrous;
    if let Some(fmt) = encoded {
        // The frames arrive wrapped in a small container that carries their exact timestamps
        // (see `es_mux`); a bare stream has none, and newer FFmpeg then starves the audio input.
        let container = es_mux::EsKind::from_format(fmt).map_or("mpegts", es_mux::EsKind::ffmpeg_format);
        push(&[tqs(input_queue), &["-f", container, "-i", "pipe:0"]].concat());
    } else if converted {
        let (w, h) = encoder_input_size(v);
        let size = format!("{w}x{h}");
        push(&[tqs(input_queue), &["-f", "rawvideo", "-pix_fmt", encoder_layout(&cfg.encoder).ffmpeg_pix_fmt()]].concat());
        push(&["-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"]);
        push(&["-video_size", &size, "-framerate", &fps, "-i", "pipe:0"]);
    } else {
        let size = format!("{}x{}", v.base_width, v.base_height);
        push(&[tqs(input_queue), &["-f", "rawvideo", "-pix_fmt", "bgra"]].concat());
        push(&["-video_size", &size, "-framerate", &fps, "-i", "pipe:0"]);
    }
    // Inputs 1..: one mixed audio track each.
    for port in audio_ports {
        let audio_url = format!("tcp://127.0.0.1:{port}?listen=1");
        push(&[tqs(input_queue), &["-f", "f32le", "-ar", "48000", "-ac", "2", "-i", &audio_url]].concat());
    }
    push(&["-map", "0:v"]);
    for i in 0..audio_ports.len() {
        push(&["-map", &format!("{}:a", i + 1)]);
    }

    let upload = hw.as_ref().map(|(_, f)| *f);
    if encoded.is_some() {
        push(&["-c:v", "copy"]);
    } else if converted {
        if let Some(f) = upload {
            push(&["-vf", f]);
        }
    } else {
        let downscale = v.output_width < v.base_width || v.output_height < v.base_height;
        let mut vf = format!(
            "scale={}:{}:flags={}:out_color_matrix=bt709:out_range=tv,format={}",
            v.output_width,
            v.output_height,
            if downscale { "lanczos" } else { "bicubic" },
            args::encoder_pix_fmt(&cfg.encoder.encoder)
        );
        if let Some(f) = upload {
            vf.push(',');
            vf.push_str(f);
        }
        push(&["-vf", &vf]);
    }
    if encoded.is_none() {
        push(&["-fps_mode", "cfr"]);
        a.extend(args::video_args(&cfg.encoder, v.fps));
    }

    match &cfg.target {
        Target::File { path, format } => {
            a.extend(args::audio_args(cfg.audio_codec, cfg.audio_bitrate_kbps));
            let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
            push(&["-max_muxing_queue_size", "4096"]);
            match format {
                RecordingFormat::Mp4 | RecordingFormat::Mov => push(&["-movflags", "+faststart"]),
                RecordingFormat::FragmentedMp4 => push(&["-movflags", "+frag_keyframe+empty_moov+default_base_moof"]),
                _ => {}
            }
            for (i, t) in cfg.tracks().iter().enumerate() {
                push(&[&format!("-metadata:s:a:{i}"), &format!("title=Track {}", t + 1)]);
            }
            push(&["-f", format.ffmpeg_muxer()]);
            a.push(path.to_string_lossy().into_owned());
        }
        Target::Replay { dir, segment_secs, count } => {
            a.extend(args::audio_args(AudioCodec::Aac, cfg.audio_bitrate_kbps));
            let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
            // Keyframe on every segment boundary so clips can start anywhere.
            // (A GPU-encoded stream already has a keyframe at every segment boundary.)
            if encoded.is_none() {
                let kf = format!("expr:gte(t,n_forced*{segment_secs})");
                push(&["-force_key_frames", &kf]);
            }
            push(&["-max_muxing_queue_size", "4096"]);
            push(&["-f", "segment", "-segment_time", &segment_secs.to_string()]);
            // Timestamps run on across segments (no reset): saving joins the segments end to end, and
            // per-segment timestamps left a ~50 ms hole at every 2 s boundary (a visible hitch).
            push(&["-segment_wrap", &count.to_string(), "-segment_format", "mpegts"]);
            a.push(dir.join("seg%03d.ts").to_string_lossy().into_owned());
        }
        Target::Stream { url } => {
            let mux = stream_muxer(url);
            // Live protocols: FLV/RTMP needs AAC, WebRTC (WHIP) needs Opus.
            let codec = if mux == "whip" { AudioCodec::Opus } else { AudioCodec::Aac };
            a.extend(args::audio_args(codec, cfg.audio_bitrate_kbps));
            let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
            push(&["-max_muxing_queue_size", "4096"]);
            if mux == "flv" {
                push(&["-flvflags", "no_duration_filesize"]);
            }
            push(&["-f", mux, url]);
        }
    }
    a
}

/// Hides stream keys in logs.
pub(crate) fn redact(argv: &[String]) -> Vec<String> {
    argv.iter()
        .map(|a| {
            let lower = a.to_ascii_lowercase();
            if lower.starts_with("rtmp") || lower.starts_with("srt://") || lower.starts_with("http") {
                match a.rfind('/') {
                    Some(i) if !lower.starts_with("srt://") => format!("{}/****", &a[..i]),
                    _ => a.split('?').next().unwrap_or("").to_string() + "?****",
                }
            } else {
                a.clone()
            }
        })
        .collect()
}
