//! Temporary measurement: where does an FFI engine's 5 s per test go?
fn main() {
    let mut create = Vec::new();
    let mut destroy = Vec::new();
    for _ in 0..4 {
        let t = std::time::Instant::now();
        let handle = ferrous_ffi::ferrous_engine_create();
        create.push(t.elapsed());
        let t = std::time::Instant::now();
        unsafe { ferrous_ffi::ferrous_engine_destroy(handle) };
        destroy.push(t.elapsed());
    }
    println!("ABI create  : {:?}", create);
    println!("ABI destroy : {:?}", destroy);

    // Audio capture off (the test constructor), monitor still on.
    let mut settings = ferrous_core::Settings::default();
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    let mut create_quiet = Vec::new();
    let mut destroy_quiet = Vec::new();
    for _ in 0..4 {
        let t = std::time::Instant::now();
        let handle = ferrous_ffi::create_with_settings(
            settings.clone(),
            ferrous_core::SceneCollection::default(),
        );
        create_quiet.push(t.elapsed());
        let t = std::time::Instant::now();
        unsafe { ferrous_ffi::ferrous_engine_destroy(handle) };
        destroy_quiet.push(t.elapsed());
    }
    println!("quiet create: {:?}", create_quiet);
    println!("quiet destroy: {:?}", destroy_quiet);
}
