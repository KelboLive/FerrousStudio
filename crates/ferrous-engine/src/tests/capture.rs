//! Capture engine tests.
//!
//! Tests browser capture sizing, source copying, stinger clips,
//! and virtual camera start/stop.

use super::*;

mod stinger_clip_tests {
    use super::*;

    /// A two-second clip made by FFmpeg, or `None` where there is no FFmpeg.
    fn clip(name: &str) -> Option<(PathBuf, PathBuf)> {
        let ffmpeg = ferrous_encode::ffmpeg::locate("");
        let path = std::env::temp_dir().join(format!("{name}-{}.mkv", std::process::id()));
        let made = ferrous_encode::ffmpeg::command(&ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("testsrc=s=320x180:r=30:d=2")
            .args(["-c:v", "ffv1"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());
        made.then_some((ffmpeg, path))
    }

    /// Opening and closing a clip never holds up the thread that draws, and the transition waits
    /// for the first picture instead of running past it.
    #[test]
    fn a_clip_opens_and_closes_off_the_render_thread() {
        let Some((ffmpeg, path)) = clip("ferrous-stinger") else {
            eprintln!("no FFmpeg here: skipped");
            return;
        };
        let asked = Instant::now();
        let mut c = StingerClip::open(&path, &ffmpeg, 60, None);
        let open = asked.elapsed();
        assert!(c.waiting(), "nothing can have been decoded yet");
        let mut frames = 0;
        while c.waiting() {
            frames += 1;
            thread::sleep(Duration::from_millis(5));
        }
        let first = asked.elapsed();
        assert!(c.latest_frame().is_some() || first >= StingerClip::PATIENCE);
        let closing = Instant::now();
        drop(c);
        let close = closing.elapsed();
        eprintln!("open {open:?}, first picture {first:?} ({frames} looks), close {close:?}");
        assert!(open < Duration::from_millis(50), "{open:?}");
        assert!(close < Duration::from_millis(50), "{close:?}");
        let _ = std::fs::remove_file(path);
    }

    /// A file that is not there must not hold the outgoing scene for the whole patience.
    #[test]
    fn a_missing_clip_is_given_up_on() {
        let ffmpeg = ferrous_encode::ffmpeg::locate("");
        let mut c = StingerClip::open(Path::new("/no/such/clip.webm"), &ffmpeg, 60, None);
        let asked = Instant::now();
        while c.waiting() {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(asked.elapsed() <= StingerClip::PATIENCE + Duration::from_millis(200));
        assert!(c.latest_frame().is_none());
    }

    /// What the render loop used to wait for: opening and closing in one go.
    #[test]
    #[ignore = "benchmark: prints how long a clip holds up its caller"]
    fn opening_inline_cost() {
        let Some((ffmpeg, path)) = clip("ferrous-stinger-inline") else {
            return;
        };
        let config = SourceConfig::Media {
            input: path.display().to_string(),
            looping: false,
            hw_decode: true,
        };
        let ctx = ferrous_capture::SourceContext {
            ffmpeg,
            audio: None,
            item_id: 0,
            fps: 60,
            notice: None,
        };
        for _ in 0..4 {
            let t = Instant::now();
            let source = ferrous_capture::create_source(&config, &ctx).unwrap();
            let open = t.elapsed();
            thread::sleep(Duration::from_millis(400));
            let t = Instant::now();
            drop(source);
            println!("inline: open {open:?}, close {:?}", t.elapsed());
        }
    }
}

mod browser_capture_size_tests {
    use super::*;

    fn page(auto_size: bool) -> SourceConfig {
        SourceConfig::Browser {
            url: "https://example.com".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            css: String::new(),
            auto_size,
            gpu_path: false,
        }
    }

    fn env_with(vertical_canvas: Option<(u32, u32)>, canvas: (u32, u32)) -> SourceEnv {
        let (events, _rx) = crossbeam_channel::bounded(4);
        SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            events,
            retry: Arc::new(Mutex::new(HashSet::new())),
            media_controls: Arc::new(Mutex::new(Vec::new())),
            link_receivers: Arc::new(Mutex::new(HashMap::new())),
            canvas,
            vertical_canvas,
        }
    }

    /// A browser item's auto capture is the largest of its program/vertical placements, never
    /// bigger than the page itself, and only when the source opts in.
    #[test]
    fn auto_browser_capture_follows_the_shown_size_without_upscaling() {
        let mut c = SceneCollection::default();
        let id = c.add_item("page", page(true));
        let set_scale = |c: &mut SceneCollection, sx: f32, sy: f32| {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.transform.scale_x = sx;
            item.transform.scale_y = sy;
        };
        let off = env_with(None, (1920, 1080));
        let capture =
            |c: &SceneCollection, env: &SourceEnv| auto_capture_sizes(c, env).get(&id).copied();

        // A third of its size on the canvas: two samples per shown pixel.
        set_scale(&mut c, 1.0 / 3.0, 1.0 / 3.0);
        assert_eq!(capture(&c, &off), Some((1280, 720)));

        // Larger than the page: no upscale.
        set_scale(&mut c, 2.0, 2.0);
        assert_eq!(capture(&c, &off), Some((1920, 1080)));

        // A big vertical placement wins, so one capture serves both canvases.
        set_scale(&mut c, 1.0 / 3.0, 1.0 / 3.0);
        c.scenes[0]
            .vertical
            .push(ferrous_core::scene::VerticalPlacement {
                item_id: id,
                visible: true,
                transform: ferrous_core::Transform {
                    scale_x: 0.5,
                    scale_y: 0.5,
                    ..Default::default()
                },
            });
        let vertical = env_with(Some((720, 1280)), (1920, 1080));
        assert_eq!(capture(&c, &vertical), Some((1920, 1080)));

        // Opting out keeps the old full-size capture.
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .source = page(false);
        assert_eq!(capture(&c, &vertical), None);
    }

    /// A Source Clone shares its original's capture: a big clone must size the capture, or it
    /// would upscale a picture sized for a small original.
    #[test]
    fn a_clone_sizes_the_shared_browser_capture() {
        let mut c = SceneCollection::default();
        let page_id = c.add_item("page", page(true));
        let set_scale = |c: &mut SceneCollection, id: u64, sx: f32, sy: f32| {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.transform.scale_x = sx;
            item.transform.scale_y = sy;
        };
        set_scale(&mut c, page_id, 0.25, 0.25);
        let env = env_with(None, (1920, 1080));
        // Only the small original: a capture for it.
        let sizes = auto_capture_sizes(&c, &env);
        assert_eq!(sizes.get(&page_id), Some(&(960, 540)));

        // A clone shown at full size needs a full-size capture.
        let clone = c.add_item("clone", SourceConfig::Clone { source: page_id });
        set_scale(&mut c, clone, 1.0, 1.0);
        let sizes = auto_capture_sizes(&c, &env);
        assert_eq!(sizes.get(&page_id), Some(&(1920, 1080)));
    }

    /// A smaller auto-sized frame is mapped back to the page's own pixels, so it lands where the
    /// full-size capture did (scale and crop included).
    #[test]
    fn auto_browser_frames_map_back_to_the_page_size() {
        let mut c = SceneCollection::default();
        let id = c.add_item("page", page(true));
        let mut item = c.scenes[0]
            .items
            .iter()
            .find(|i| i.id == id)
            .expect("added")
            .clone();
        item.transform.scale_x = 1.0 / 3.0;
        item.transform.scale_y = 1.0 / 3.0;
        item.transform.crop = [30, 0, 0, 0];
        let frame = VideoFrame::new(640, 360, vec![0; 640 * 360 * 4]);
        let t = transform_for_frame(&item, &frame, Some(&c), item.transform);
        let (w, h) = t.output_size(frame.width, frame.height);
        let (want_w, want_h) = item.transform.output_size(1920, 1080);
        assert!((w - want_w).abs() < 1.0, "{w} vs {want_w}");
        assert!((h - want_h).abs() < 1.0, "{h} vs {want_h}");
        assert_eq!(t.crop, [10, 0, 0, 0], "crop moves into capture pixels");

        // A non-auto browser (or a frame already at the page size) is left alone.
        item.source = page(false);
        assert_eq!(
            transform_for_frame(&item, &frame, Some(&c), item.transform),
            item.transform
        );
    }
}

mod vcam_tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn bgra_only_around_the_camera_deadline() {
        let interval = ms(31); // 1000 / 30 - 2
        let period = ms(16); // a 60 fps canvas
                             // Right after a send: nothing due, nothing requested.
        assert!(!vcam_wants_bgra(ms(0), interval, period, true, true));
        // The frame before the deadline asks for the picture the send will use (pipelined
        // read-back returns the picture drawn a frame ago).
        assert!(vcam_wants_bgra(ms(16), interval, period, true, true));
        // The due frame already has that picture on its way, so it doesn't ask again...
        assert!(!vcam_wants_bgra(ms(33), interval, period, true, true));
        // ...unless the previous frame asked for nothing, in which case it must recover one.
        assert!(vcam_wants_bgra(ms(33), interval, period, true, false));
        // A late frame is due; it keeps the camera fed even between requests.
        assert!(vcam_wants_bgra(ms(500), interval, period, true, false));
        // Without pipelining the read-back is this frame's picture, so only a due frame asks.
        assert!(!vcam_wants_bgra(ms(16), interval, period, false, true));
        assert!(!vcam_wants_bgra(ms(0), interval, period, false, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, false, true));
    }

    #[test]
    fn a_30_fps_canvas_reads_back_every_frame() {
        // At 30 fps every frame is due, so each one requests the picture for the next: the
        // camera's rate and the canvas rate are the same, and no frame may be skipped.
        let interval = ms(31);
        let period = ms(33);
        assert!(vcam_wants_bgra(ms(33), interval, period, false, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, true, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, true, false));
    }

    #[test]
    fn every_request_is_followed_by_a_feed_frame() {
        // Simulates the 60 fps loop: each request supplies the picture for the due send one frame
        // later, and no two frames in a row go without a request (which could starve the camera).
        let interval = ms(31);
        let period = ms(16);
        let mut since = interval;
        let mut requested_last = false;
        let mut requests = 0;
        let mut sends = 0;
        for _ in 0..40 {
            let ask = vcam_wants_bgra(since, interval, period, true, requested_last);
            // This frame's picture was requested on the previous one.
            let has_data = requested_last;
            if has_data && since >= interval {
                sends += 1;
                since = ms(0);
            }
            since += period;
            if ask {
                requests += 1;
            }
            requested_last = ask;
        }
        assert!(requests >= 15, "asked {requests} times for 40 frames");
        assert!(sends >= 15, "fed the camera {sends} times for 40 frames");
    }
}

mod vcam_start_tests {
    use super::*;

    /// A cancelled start returns before the driver reports, so a stop during `Starting` cannot hang
    /// the caller on Media Foundation. `start_virtual_camera_cancellable` then joins the worker.
    #[test]
    fn a_cancelled_vcam_start_does_not_wait_for_the_driver() {
        let (_tx, rx) = crossbeam_channel::bounded(1);
        let cancel = StartCancel::new();
        cancel.cancel();
        let error = wait_for_vcam_start(&rx, &cancel).unwrap_err();
        assert!(format!("{error:#}").contains("cancelled"), "{error:#}");
    }

    /// The handshake carries a driver failure back as the start's error instead of leaving an
    /// output that reports active.
    #[test]
    fn a_failed_camera_registration_is_the_starts_error() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        tx.send(Err(anyhow::anyhow!(
            "Windows refused to create the virtual camera"
        )))
        .unwrap();
        let error = wait_for_vcam_start(&rx, &StartCancel::new()).unwrap_err();
        assert!(format!("{error:#}").contains("refused"), "{error:#}");
    }

    /// If the thread dies before reporting, the caller gets an error rather than waiting forever
    /// for a camera that will never be registered.
    #[test]
    fn a_dead_camera_thread_fails_the_start() {
        let (tx, rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        drop(tx);
        let error = wait_for_vcam_start(&rx, &StartCancel::new()).unwrap_err();
        assert!(format!("{error:#}").contains("exited"), "{error:#}");
    }

    /// Stopping takes the handle and joins the worker (which removes the camera on its own thread),
    /// so a start after the stop cannot race a camera that is still registered.
    #[test]
    fn dropping_the_camera_handle_joins_its_worker() {
        let (tx, _frames) = crossbeam_channel::bounded(1);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread = {
            let (stop, done) = (stop.clone(), done.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(2));
                }
                done.store(true, Ordering::Relaxed);
            })
        };
        let camera = VirtualCamera {
            tx,
            stop,
            thread: Some(thread),
            status: Arc::new(VcamStats::default()),
            started: Instant::now(),
            last_sent: Instant::now(),
        };
        drop(camera);
        assert!(
            done.load(Ordering::Relaxed),
            "the stop joined the worker that removes the camera"
        );
    }
}

mod source_copy_tests {
    use super::*;

    /// Composes one full-canvas layer and returns the canvas bytes: the composed picture, not just
    /// the source bytes underneath it.
    fn compose(frame: &VideoFrame, size: (u32, u32)) -> Vec<u8> {
        let none: &[ferrous_render::filters::GpuFilter] = &[];
        let layer = ferrous_render::Layer {
            frame,
            transform: ferrous_core::Transform::default(),
            filters: none,
        };
        ferrous_render::Compositor::new(size.0, size.1)
            .compose(&[layer])
            .data
            .to_vec()
    }

    /// The first picture out of a fresh pool *is* the old clone-and-repaint frame (`basic.rs`
    /// checks that against the old algorithm byte for byte). Here the same picture is asked for
    /// again from a buffer that has held other pictures and been rotated by a held frame: the
    /// source bytes and the composed canvas must both be identical.
    #[test]
    fn a_recycled_test_pattern_composes_the_same_canvas() {
        let size = (160, 90);
        let mut fresh = ferrous_capture::TestPatternSource::new(size.0, size.1);
        let wanted = fresh.frame_at(1.25);

        let mut reused = ferrous_capture::TestPatternSource::new(size.0, size.1);
        // Hold a frame so the pool has to put the picture in a second buffer, then let go: the
        // next poll recycles the one left over from several pictures ago.
        let mut held = reused.frame_at(0.1);
        for t in [0.4, 2.7, 3.9, 0.05] {
            held = reused.frame_at(t);
        }
        drop(held);
        let recycled = reused.frame_at(1.25);

        assert_eq!(
            *recycled.data, *wanted.data,
            "a recycled buffer must hold the same picture"
        );
        assert_eq!(
            compose(&recycled, size),
            compose(&wanted, size),
            "the composed canvas must be identical"
        );
    }
}
