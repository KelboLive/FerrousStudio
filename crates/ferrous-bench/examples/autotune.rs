//! Run the B12 auto-tune from a shell and save the evidence.
//!
//! ```text
//! cargo run -p ferrous-bench --example autotune -- --json autotune.json
//! cargo run -p ferrous-bench --example autotune -- --4k --clip gameplay.mkv
//! ```
//!
//! The routine only measures and recommends. It does not change any live
//! stream/recording settings.

use std::path::PathBuf;

use anyhow::{bail, Context};
use ferrous_bench::autotune::{self, AutotuneConfig, TuneSource};
use ferrous_core::RateControl;

fn main() {
    if let Err(e) = real_main() {
        eprintln!("auto-tune failed: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> anyhow::Result<()> {
    let mut cfg = AutotuneConfig::default();
    let mut json_path = std::env::temp_dir().join("ferrous-autotune.json");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            "--width" => cfg.width = parse(&value(&mut args, "--width")?)?,
            "--height" => cfg.height = parse(&value(&mut args, "--height")?)?,
            "--fps" => cfg.fps = parse(&value(&mut args, "--fps")?)?,
            "--seconds" => cfg.clip_secs = parse(&value(&mut args, "--seconds")?)?,
            "--budget" => cfg.time_budget_secs = parse(&value(&mut args, "--budget")?)?,
            "--headroom" => cfg.headroom = parse(&value(&mut args, "--headroom")?)?,
            "--quality" => cfg.base.quality = parse(&value(&mut args, "--quality")?)?,
            "--bitrate" => cfg.base.bitrate_kbps = parse(&value(&mut args, "--bitrate")?)?,
            "--rate-control" => {
                cfg.base.rate_control = parse_rate_control(&value(&mut args, "--rate-control")?)?;
            }
            "--presets" => cfg.presets_per_encoder = parse(&value(&mut args, "--presets")?)?,
            "--max-candidates" => {
                cfg.max_candidates = parse(&value(&mut args, "--max-candidates")?)?;
            }
            "--no-vmaf" => cfg.measure_vmaf = false,
            "--no-verify" => cfg.verify_realtime = false,
            "--verify-seconds" => {
                cfg.verify_secs = parse(&value(&mut args, "--verify-seconds")?)?;
            }
            "--all-hardware-paths" => cfg.all_hardware_paths = true,
            "--clip" => cfg.source = TuneSource::Clip(PathBuf::from(value(&mut args, "--clip")?)),
            "--ffmpeg" => cfg.ffmpeg = PathBuf::from(value(&mut args, "--ffmpeg")?),
            "--json" => json_path = PathBuf::from(value(&mut args, "--json")?),
            "--disabled" => cfg.enabled = false,
            "--4k" => {
                cfg.width = 3840;
                cfg.height = 2160;
            }
            other => bail!("unknown argument {other}; use --help"),
        }
    }

    let result = autotune::run(&cfg).context("auto-tune run")?;
    println!("{}", result.summary());

    if json_path.as_os_str() == "-" {
        println!("{}", result.to_json_pretty()?);
    } else {
        std::fs::write(&json_path, result.to_json_pretty()?)
            .with_context(|| format!("writing {}", json_path.display()))?;
        println!("\nJSON written to {}", json_path.display());
    }
    Ok(())
}

fn value(args: &mut impl Iterator<Item = String>, name: &str) -> anyhow::Result<String> {
    args.next()
        .ok_or_else(|| anyhow::anyhow!("{name} needs a value"))
}

fn parse<T: std::str::FromStr>(value: &str) -> anyhow::Result<T>
where
    T::Err: std::fmt::Display,
{
    value
        .parse()
        .map_err(|e| anyhow::anyhow!("bad value {value:?}: {e}"))
}

fn parse_rate_control(value: &str) -> anyhow::Result<RateControl> {
    Ok(match value.to_ascii_lowercase().as_str() {
        "cbr" => RateControl::Cbr,
        "vbr" => RateControl::Vbr,
        "quality" | "crf" | "cq" => RateControl::Quality,
        "cqp" | "qp" => RateControl::Cqp,
        other => bail!("unknown rate control {other:?}; use cbr, vbr, quality or cqp"),
    })
}

fn print_help() {
    println!(
        "Ferrous auto-tune (BEYOND-OBS B12)

Encodes a short representative clip with every usable encoder/preset, measures
speed, first packet, real-time drops and VMAF (or SSIM), then prints a
recommendation. It never changes live settings.

USAGE:
  cargo run -p ferrous-bench --example autotune -- [OPTIONS]

OPTIONS:
  --4k                     Use 3840x2160 instead of 1920x1080
  --width N --height N     Clip resolution (default 1920x1080)
  --fps N                  Target frame rate (default 60)
  --seconds N              Clip length per trial (default 2.0)
  --budget N               Whole-run ceiling in seconds (default 75)
  --headroom N             Required real-time multiple (default 1.2)
  --quality N              Base CRF/CQ/QP value (default 20)
  --bitrate N              Base CBR/VBR bitrate in kbps
  --rate-control MODE      cbr, vbr, quality (default) or cqp
  --presets N              Presets per encoder, 1-4 (default 3)
  --max-candidates N       Timed candidate cap (default 16)
  --all-hardware-paths     Test every hardware encoder, not one per codec
  --clip PATH              Use a real clip instead of the synthetic source
  --no-vmaf                Force SSIM even when libvmaf is available
  --no-verify              Skip the real-time dropped-frame feed
  --verify-seconds N       Length of that feed (default 1.0)
  --ffmpeg PATH            FFmpeg binary (default: PATH)
  --json PATH              Where to write JSON ('-' for stdout)
  --disabled               Prove the routine is disabled; writes a small JSON
  -h, --help               Show this help"
    );
}
