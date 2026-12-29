//! Can this machine actually do what it is being asked to do?
//!
//! A small, **cited** model: every threshold below is a number this repository measured, and each
//! one names the file it came from. Two are interpolations and say so, with the experiment that
//! would replace them with a measurement. Nothing here guesses a GPU's speed from its name: an
//! adapter this project has not measured is [`AdapterClass::Generic`], and a generic adapter is
//! never [`Capability::Ok`].
//!
//! The three verdicts are what the UI needs:
//!
//! * [`Capability::Ok`] — the request is inside a measured envelope. Offer it plainly.
//! * [`Capability::Marginal`] — it will probably work, and here is the number that says why it is not
//!   a promise. Offer it, with the reason.
//! * [`Capability::No`] — the evidence says it will not keep up. Do not offer it; say what would.
//!
//! `docs/HARDWARE-CAPABILITY.md` is the matrix this code implements, with the full evidence table.

use crate::settings::{GpuVendor, HardwareFacts};

/// The verdict for one (adapter, encoder, size, fps) request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capability {
    /// Inside a measured envelope for this machine.
    Ok,
    /// Probably fine; the reason carries the number (and the file) that makes it a warning.
    Marginal(String),
    /// The evidence says it will not keep up. The reason says what would.
    No(String),
}

impl Capability {
    /// Whether the verdict is `Ok` (inside the measured envelope for this machine).
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }

    /// The reason when the verdict is not `Ok` (empty for `Ok`).
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Ok => None,
            Self::Marginal(reason) | Self::No(reason) => Some(reason),
        }
    }
}

/// The adapter family a measurement belongs to. Only the two machines in `docs/HARDWARE.md` have
/// been validated; anything else is `Generic` on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterClass {
    /// The gaming PC in `docs/HARDWARE.md`: RTX 4070 Ti SUPER (Ada), the machine every timing in
    /// `tools/pipeline-budget-baseline.json` was captured on.
    Rtx4070TiSuper,
    /// The streaming PC in `docs/HARDWARE.md`: RTX 2070 SUPER (Turing), validated for 1080p60 and
    /// zero-copy NVENC but with no pipeline-budget row of its own.
    Rtx2070Super,
    /// A hardware adapter this project has not measured. Never `Ok`.
    Generic,
    /// No hardware compositor (WARP, llvmpipe, the CPU renderer).
    Software,
}

/// How the encoder is fed. The zero-copy path exists for NVENC only in this build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderClass {
    /// NVIDIA's encoder, in-process, fed from the canvas (the measured zero-copy path).
    Nvenc,
    /// A CPU encoder (x264/x265/SVT-AV1…), fed over the FFmpeg pipe.
    Software,
    /// AMF/Quick Sync/D3D12-VA/Vulkan Video: hardware, but through FFmpeg today.
    OtherHardware,
}

/// The size class of a request, by **pixels per second** so 4K30 and 1440p60 are comparable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// ≤ 1080p60-equivalent (124.4 Mpx/s): the envelope of the measured `light` row.
    Sd,
    /// ≤ 1440p60-equivalent (221.2 Mpx/s).
    Medium,
    /// ≤ 4K30-equivalent (248.8 Mpx/s): 4K at or below 30 fps.
    High,
    /// Anything above (4K60 is 497.7 Mpx/s).
    Extreme,
}

impl Tier {
    /// A short label for the tier's upper bound, for readouts.
    pub fn label(self) -> &'static str {
        match self {
            Self::Sd => "1080p60",
            Self::Medium => "1440p60",
            Self::High => "4K30",
            Self::Extreme => "4K60 or more",
        }
    }
}

/// One measured (or explicitly estimated) number the model applies.
///
/// A test in this module rejects an empty or uncited `source`, so a future edit cannot add a
/// threshold without saying where it came from.
pub struct Evidence {
    /// The name the model looks the number up by.
    pub id: &'static str,
    /// What it measures.
    pub what: &'static str,
    /// The number, in the unit `unit` names.
    pub value: f64,
    pub unit: &'static str,
    /// File and number. `docs/HARDWARE-CAPABILITY.md` repeats these.
    pub source: &'static str,
    /// True when this is an interpolation or a rule of thumb rather than a measurement; the reason
    /// strings say so, and the doc names the experiment that would settle it.
    pub estimate: bool,
}

/// The numbers the model applies. Every one names its file.
pub const EVIDENCE: &[Evidence] = &[
    Evidence {
        id: "work-1080p60-gpu",
        what: "render work per frame, 1920x1080 at 60 fps, GPU compositor",
        value: 1.13,
        unit: "ms/frame",
        source: "tools/pipeline-budget-baseline.json scene \"light\" (captured 2026-12-09, RTX 4070 Ti SUPER): workMs.mean 1.13",
        estimate: false,
    },
    Evidence {
        id: "work-1080p60-cpu",
        what: "render work per frame, 1920x1080 at 60 fps, CPU compositor",
        value: 2.01,
        unit: "ms/frame",
        source: "docs/archive/PERFORMANCE.md: \"render_bench, CPU, 1080p60 light 2.01 ms work/frame\"",
        estimate: false,
    },
    Evidence {
        id: "work-4k60-gpu",
        what: "render work per frame, 3840x2160 at 60 fps, GPU compositor",
        value: 2.91,
        unit: "ms/frame",
        source: "tools/pipeline-budget-baseline.json scene \"4k\" (captured 2026-12-09): workMs.mean 2.91, 0 lagged frames in 10 s",
        estimate: false,
    },
    Evidence {
        id: "work-1440p60-gpu",
        what: "render work per frame, 2560x1440 at 60 fps, GPU compositor",
        value: 1.59,
        unit: "ms/frame",
        source: "ESTIMATE: interpolated between the measured 1080p60 (1.13 ms) and 4K60 (2.91 ms) rows of tools/pipeline-budget-baseline.json by pixel count; no 1440p row exists yet (experiment: add a 1440p scene to tools/pipeline-budget.ps1)",
        estimate: true,
    },
    Evidence {
        id: "frame-budget-60",
        what: "the time one frame has at 60 fps",
        value: 16.67,
        unit: "ms",
        source: "docs/archive/PERFORMANCE.md: \"at 60 fps a frame is 16.7 ms\"",
        estimate: false,
    },
    Evidence {
        id: "canvas-4k-shared-ring",
        what: "VRAM for the 4K shared encoder ring (three BGRA slots)",
        value: 94.95,
        unit: "MiB",
        source: "docs/archive/ENC-PROBE.md gate \"4K vram encoder\": 94.95 MiB at 4K (3 x 3840 x 2160 x 4)",
        estimate: false,
    },
    Evidence {
        id: "canvas-4k-baseline-vram",
        what: "VRAM the 4K bench scene itself holds",
        value: 50.0,
        unit: "MiB",
        source: "tools/pipeline-budget-baseline.json scene \"4k\" (captured 2026-12-09): pipe.vramMB 50",
        estimate: false,
    },
];

/// The decisions (not numbers): each verdict that is not `Ok` for a reason other than a measured
/// time names one of these.
pub const RULES: &[Evidence] = &[
    Evidence {
        id: "rule-4k60-output-untested",
        what: "4K60 recording/streaming end to end",
        value: 0.0,
        unit: "untested",
        source: "docs/HARDWARE.md: \"4K60 recording and streaming, end to end | Untested\" (no 4K panel to validate against)",
        estimate: false,
    },
    Evidence {
        id: "rule-software-4k-live",
        what: "a software encoder at 4K above 30 fps",
        value: 0.0,
        unit: "rule",
        source: "ESTIMATE (a rule of thumb, not a measurement; experiment: cargo run -p ferrous-bench --example autotune, which measures encoder candidates): docs/archive/APP-ERIC.md warning `4k-software`: \"4K or larger output, above 30 fps, software encoder. Most CPUs cannot encode 4K60 live; frames arrive late.\"",
        estimate: true,
    },
    Evidence {
        id: "rule-two-machines-validated",
        what: "which adapters have been validated at all",
        value: 0.0,
        unit: "rule",
        source: "docs/HARDWARE.md: GPU compositor and zero-copy NVENC tested on RTX 4070 Ti SUPER and RTX 2070 SUPER only",
        estimate: false,
    },
    Evidence {
        id: "rule-amf-qsv-not-zero-copy",
        what: "AMD/Intel hardware encoders in this build",
        value: 0.0,
        unit: "rule",
        source: "docs/HARDWARE.md hardware matrix, 2 rows: \"AMD zero-copy encoding (AMF) Not implemented\" and \"Intel zero-copy encoding (Quick Sync) Not implemented\" - both run through FFmpeg",
        estimate: false,
    },
    Evidence {
        id: "rule-pipe-bytes",
        what: "what a non-zero-copy hardware encoder costs per frame",
        value: 4.0,
        unit: "bytes/pixel (BGRA over the pipe, vs 1.5 for NV12)",
        source: "docs/archive/PROGRESS.md: the pipe carries 1.5 bytes per pixel on the NV12 path instead of 4 (BGRA); docs/archive/wip/perf/AUDIT-ENCODE.md A2: -62 % pipe bytes with NV12",
        estimate: false,
    },
];

fn value(id: &str) -> f64 {
    EVIDENCE
        .iter()
        .chain(RULES)
        .find(|e| e.id == id)
        .map_or(f64::NAN, |e| e.value)
}

fn source(id: &str) -> &'static str {
    EVIDENCE
        .iter()
        .chain(RULES)
        .find(|e| e.id == id)
        .map_or("", |e| e.source)
}

impl HardwareFacts {
    /// The adapter family, from the name the renderer reports (`HardwareFacts::adapter`).
    pub fn adapter_class(&self) -> AdapterClass {
        let name = self.adapter.to_ascii_lowercase();
        if name.contains("4070 ti super") {
            AdapterClass::Rtx4070TiSuper
        } else if name.contains("2070 super") {
            AdapterClass::Rtx2070Super
        } else if self.vendor == GpuVendor::Microsoft
            || name.contains("cpu")
            || name.contains("warp")
            || name.contains("llvmpipe")
        {
            AdapterClass::Software
        } else {
            AdapterClass::Generic
        }
    }

    /// Will this machine do `width` x `height` at `fps` with `encoder`?
    ///
    /// The answer is the **worse** of the render side (the compositor's measured or estimated work
    /// against the frame budget) and the encode side (the encoder family at this size). Every reason
    /// names the number and the file behind it.
    pub fn capability(&self, width: u32, height: u32, fps: u32, encoder: &str) -> Capability {
        let (width, height, fps) = (width.max(1), height.max(1), fps.max(1));
        let tier = tier(width, height, fps);
        let encoder_class = encoder_class(encoder);
        let adapter = self.adapter_class();
        let render = render_verdict(adapter, tier, fps);
        let encode = encode_verdict(encoder_class, tier, fps);
        worse(render, encode)
    }
}

/// Classifies an FFmpeg encoder name.
pub fn encoder_class(encoder: &str) -> EncoderClass {
    let name = encoder.to_ascii_lowercase();
    if name.contains("nvenc") {
        EncoderClass::Nvenc
    } else if name.contains("amf")
        || name.contains("qsv")
        || name.contains("d3d12va")
        || name.contains("vulkan")
        || name.contains("videotoolbox")
        || name.contains("vaapi")
    {
        EncoderClass::OtherHardware
    } else {
        EncoderClass::Software
    }
}

/// The size class of a request from its pixel rate (tiers are rounded up with a 5 % margin so an
/// odd 1080p variant does not fall out of its own class).
pub fn tier(width: u32, height: u32, fps: u32) -> Tier {
    let rate = f64::from(width) * f64::from(height) * f64::from(fps);
    let sd = 1920.0 * 1080.0 * 60.0 * 1.05;
    let medium = 2560.0 * 1440.0 * 60.0 * 1.05;
    let high = 3840.0 * 2160.0 * 30.0 * 1.05;
    if rate <= sd {
        Tier::Sd
    } else if rate <= medium {
        Tier::Medium
    } else if rate <= high {
        Tier::High
    } else {
        Tier::Extreme
    }
}

/// The compositor side: measured work per frame against the frame budget of the requested rate.
fn render_verdict(adapter: AdapterClass, tier: Tier, fps: u32) -> Capability {
    let budget = 1000.0 / f64::from(fps.max(1));
    let (work, estimate) = match tier {
        Tier::Sd => (value("work-1080p60-gpu"), false),
        Tier::Medium => (value("work-1440p60-gpu"), true),
        Tier::High | Tier::Extreme => (value("work-4k60-gpu"), false),
    };
    // The CPU compositor has its own measured row at 1080p60 and scales with pixels like the GPU one.
    let work = if adapter == AdapterClass::Software && tier == Tier::Sd {
        value("work-1080p60-cpu")
    } else {
        work
    };
    match adapter {
        AdapterClass::Generic => Capability::Marginal(format!(
            "This adapter has not been measured ({}). Expect about {work:.2} ms of render work per \
             frame for {} - compare with the {budget:.2} ms frame budget. Measure it with \
             tools/pipeline-budget.ps1 before trusting a bigger canvas.",
            source("rule-two-machines-validated"),
            tier.label()
        )),
        AdapterClass::Rtx2070Super if tier > Tier::Sd => Capability::Marginal(format!(
            "This adapter is validated at 1080p60 only ({}). {} is untested on it; start with \
             1080p60 and measure with tools/pipeline-budget.ps1.",
            source("rule-two-machines-validated"),
            tier.label()
        )),
        _ if work > budget * 0.5 => Capability::Marginal(format!(
            "{work:.2} ms of render work per frame for {} is {} % of the {budget:.2} ms frame \
             budget ({}). It fits, with little headroom for a game on the same GPU.",
            tier.label(),
            (work / budget * 100.0).round() as i64,
            if estimate {
                format!("an estimate: {}", source("work-1440p60-gpu"))
            } else {
                format!(
                    "measured: {}",
                    source(if tier == Tier::Sd {
                        "work-1080p60-gpu"
                    } else {
                        "work-4k60-gpu"
                    })
                )
            }
        )),
        _ => Capability::Ok,
    }
}

/// The encode side: what the encoder family can keep up with at this size.
fn encode_verdict(class: EncoderClass, tier: Tier, _fps: u32) -> Capability {
    match class {
        EncoderClass::Nvenc => match tier {
            Tier::Sd | Tier::Medium => Capability::Ok,
            Tier::High | Tier::Extreme => Capability::Marginal(format!(
                "The 4K canvas is measured ({} ms of render work at 4K60, {} MB of VRAM) but the \
                 end-to-end 4K output is untested ({}). Expect it to work and to need tuning: {} \
                 MiB of VRAM for the shared encoder ring alone ({}).",
                value("work-4k60-gpu"),
                value("canvas-4k-baseline-vram"),
                source("rule-4k60-output-untested"),
                value("canvas-4k-shared-ring"),
                source("canvas-4k-shared-ring")
            )),
        },
        EncoderClass::Software => match tier {
            Tier::Sd => Capability::Ok,
            Tier::Medium => Capability::Marginal(format!(
                "x264 at 1440p60 competes with the game for the CPU: the stream is encoded on the \
                 CPU, and this is the size where the guide stops recommending it ({}). It works if \
                 the CPU has room; measure it with cargo run -p ferrous-bench --example autotune.",
                source("rule-software-4k-live")
            )),
            Tier::High => Capability::Marginal(format!(
                "A software encoder at 4K30 is at the edge: most CPUs cannot keep 4K live ({}). \
                 Expect late frames if the game is using the CPU; prefer a hardware encoder.",
                source("rule-software-4k-live")
            )),
            Tier::Extreme => Capability::No(format!(
                "Most CPUs cannot encode 4K60 live: frames arrive late and the stream stutters \
                 ({}). Use a hardware encoder (NVENC is the tested path), or stream 1080p60.",
                source("rule-software-4k-live")
            )),
        },
        EncoderClass::OtherHardware => match tier {
            Tier::Sd => Capability::Ok,
            _ => Capability::Marginal(format!(
                "This encoder has no zero-copy path in this build ({}), so every frame crosses the \
                 pipe as BGRA instead of NV12 ({}). It works at {} and costs more CPU and PCIe than \
                 NVENC; measure it with cargo run -p ferrous-bench --example autotune.",
                source("rule-amf-qsv-not-zero-copy"),
                source("rule-pipe-bytes"),
                tier.label()
            )),
        },
    }
}

/// The worse of two verdicts (`No` beats `Marginal` beats `Ok`); at equal severity the render
/// side's reason is kept, since it is the one the user can act on with a smaller canvas.
fn worse(a: Capability, b: Capability) -> Capability {
    let rank = |c: &Capability| match c {
        Capability::Ok => 0,
        Capability::Marginal(_) => 1,
        Capability::No(_) => 2,
    };
    if rank(&b) > rank(&a) {
        b
    } else {
        a
    }
}

/// The verdict from the **encoder family alone**, for callers that know nothing about the adapter
/// (a preset row in Settings, which must not claim an adapter it cannot see). It applies the same
/// thresholds as [`HardwareFacts::capability`] minus the adapter class, so a preset asked for
/// 1440p60 with x264 gets the same warning a measured machine would.
pub fn encoder_capability(encoder: &str, width: u32, height: u32, fps: u32) -> Capability {
    let fps = fps.max(1);
    encode_verdict(
        encoder_class(encoder),
        tier(width.max(1), height.max(1), fps),
        fps,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(vendor: GpuVendor, adapter: &str, nvenc: bool) -> HardwareFacts {
        HardwareFacts {
            nvenc,
            adapter: adapter.into(),
            vendor,
        }
    }

    fn ge4070() -> HardwareFacts {
        measured(
            GpuVendor::Nvidia,
            "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)",
            true,
        )
    }

    fn ge2070() -> HardwareFacts {
        measured(
            GpuVendor::Nvidia,
            "GPU: NVIDIA GeForce RTX 2070 SUPER (Dx12)",
            true,
        )
    }

    fn generic() -> HardwareFacts {
        measured(
            GpuVendor::Nvidia,
            "GPU: NVIDIA GeForce RTX 4090 (Dx12)",
            true,
        )
    }

    fn cpu() -> HardwareFacts {
        measured(GpuVendor::Microsoft, "CPU", false)
    }

    fn amd() -> HardwareFacts {
        measured(GpuVendor::Amd, "GPU: AMD Radeon RX 7900 XTX (Dx12)", false)
    }

    /// The matrix this model implements (`docs/HARDWARE-CAPABILITY.md`). Each row is
    /// (adapter, encoder, width, height, fps) -> expected verdict.
    #[test]
    fn the_capability_matrix() {
        #[derive(Clone, Copy, Debug)]
        enum Want {
            Ok,
            Marginal,
            No,
        }
        type Case = (
            &'static str,
            HardwareFacts,
            &'static str,
            (u32, u32, u32),
            Want,
        );
        let holds = |want: Want, got: &Capability| {
            matches!(
                (want, got),
                (Want::Ok, Capability::Ok)
                    | (Want::Marginal, Capability::Marginal(_))
                    | (Want::No, Capability::No(_))
            )
        };
        let cases: Vec<Case> = vec![
            (
                "measured + nvenc 1080p60",
                ge4070(),
                "h264_nvenc",
                (1920, 1080, 60),
                Want::Ok,
            ),
            (
                "measured + nvenc 1440p60",
                ge4070(),
                "h264_nvenc",
                (2560, 1440, 60),
                Want::Ok,
            ),
            (
                "measured + nvenc 4K60",
                ge4070(),
                "h264_nvenc",
                (3840, 2160, 60),
                Want::Marginal,
            ),
            (
                "measured + nvenc 4K30",
                ge4070(),
                "h264_nvenc",
                (3840, 2160, 30),
                Want::Marginal,
            ),
            (
                "measured + x264 1080p60",
                ge4070(),
                "libx264",
                (1920, 1080, 60),
                Want::Ok,
            ),
            (
                "measured + x264 1440p60",
                ge4070(),
                "libx264",
                (2560, 1440, 60),
                Want::Marginal,
            ),
            (
                "measured + x264 4K30",
                ge4070(),
                "libx264",
                (3840, 2160, 30),
                Want::Marginal,
            ),
            (
                "measured + x264 4K60",
                ge4070(),
                "libx264",
                (3840, 2160, 60),
                Want::No,
            ),
            (
                "2070 + nvenc 1080p60",
                ge2070(),
                "h264_nvenc",
                (1920, 1080, 60),
                Want::Ok,
            ),
            (
                "2070 + nvenc 1440p60",
                ge2070(),
                "h264_nvenc",
                (2560, 1440, 60),
                Want::Marginal,
            ),
            (
                "2070 + nvenc 4K60",
                ge2070(),
                "h264_nvenc",
                (3840, 2160, 60),
                Want::Marginal,
            ),
            (
                "cpu compositor + x264 1080p60",
                cpu(),
                "libx264",
                (1920, 1080, 60),
                Want::Ok,
            ),
            (
                "cpu compositor + x264 1440p60",
                cpu(),
                "libx264",
                (2560, 1440, 60),
                Want::Marginal,
            ),
            (
                "cpu compositor + x264 4K60",
                cpu(),
                "libx264",
                (3840, 2160, 60),
                Want::No,
            ),
            (
                "amd + h264_amf 1080p60",
                amd(),
                "h264_amf",
                (1920, 1080, 60),
                Want::Marginal,
            ),
            (
                "amd + h264_amf 1440p60",
                amd(),
                "h264_amf",
                (2560, 1440, 60),
                Want::Marginal,
            ),
            (
                "amd + h264_amf 4K60",
                amd(),
                "h264_amf",
                (3840, 2160, 60),
                Want::Marginal,
            ),
            (
                "intel + h264_qsv 1080p60",
                measured(
                    GpuVendor::Intel,
                    "GPU: Intel(R) Arc(TM) A770 Graphics (Dx12)",
                    false,
                ),
                "h264_qsv",
                (1920, 1080, 60),
                Want::Marginal,
            ),
        ];
        for (name, facts, encoder, (w, h, fps), want) in cases {
            let got = facts.capability(w, h, fps, encoder);
            assert!(holds(want, &got), "{name}: expected {want:?}, got {got:?}");
            // A non-Ok verdict always explains itself, and its reason is not empty.
            if let Some(reason) = got.reason() {
                assert!(!reason.is_empty(), "{name}: empty reason");
            }
        }
    }

    #[test]
    fn an_unknown_adapter_is_never_ok() {
        let g = generic();
        for (w, h, fps) in [
            (1920, 1080, 60),
            (1280, 720, 60),
            (2560, 1440, 60),
            (3840, 2160, 30),
        ] {
            for encoder in ["h264_nvenc", "libx264", "h264_amf"] {
                let verdict = g.capability(w, h, fps, encoder);
                assert!(
                    !verdict.is_ok(),
                    "{w}x{h}@{fps} {encoder} on an unmeasured adapter must not be Ok"
                );
            }
        }
        // …and the reason says it is untested and cites the validation record.
        let reason = g
            .capability(1920, 1080, 60, "h264_nvenc")
            .reason()
            .unwrap()
            .to_string();
        assert!(reason.contains("not been measured"), "{reason}");
        assert!(reason.contains("HARDWARE.md"), "{reason}");
    }

    #[test]
    fn software_is_ok_at_1080p60_and_marginal_at_1440p60() {
        let pc = ge4070();
        assert_eq!(pc.capability(1920, 1080, 60, "libx264"), Capability::Ok);
        let v = pc.capability(2560, 1440, 60, "libx264");
        assert!(matches!(v, Capability::Marginal(_)), "{v:?}");
        let reason = v.reason().unwrap();
        assert!(reason.contains("x264"), "{reason}");
        assert!(reason.contains("APP-ERIC.md"), "{reason}");
        // 4K60 on x264 is a No, with the CPU rule cited.
        let v = pc.capability(3840, 2160, 60, "libx264");
        assert!(matches!(v, Capability::No(_)), "{v:?}");
        assert!(v.reason().unwrap().contains("4K60"));
    }

    /// 4K with NVENC is Marginal, not Ok and not No: the canvas is measured, the end-to-end output
    /// is not (`docs/HARDWARE.md`).
    #[test]
    fn nvenc_at_4k_is_marginal_on_todays_evidence() {
        let v = ge4070().capability(3840, 2160, 60, "h264_nvenc");
        let reason = v.reason().expect("4K NVENC is not Ok").to_string();
        assert!(matches!(v, Capability::Marginal(_)), "{v:?}");
        assert!(reason.contains("2.91"), "{reason}");
        assert!(reason.contains("HARDWARE.md"), "{reason}");
        // 1080p and 1440p NVENC are inside the measured/estimated envelope.
        assert_eq!(
            ge4070().capability(1920, 1080, 60, "h264_nvenc"),
            Capability::Ok
        );
        assert_eq!(
            ge4070().capability(2560, 1440, 60, "h264_nvenc"),
            Capability::Ok
        );
    }

    /// Every threshold or rule the model applies names a file and a number. A future edit that adds
    /// an uncited number fails here.
    #[test]
    fn every_threshold_cites_its_source() {
        for e in EVIDENCE.iter().chain(RULES) {
            assert!(!e.id.is_empty(), "{}: empty id", e.what);
            assert!(!e.source.is_empty(), "{}: no source", e.id);
            assert!(
                e.source.contains(".md") || e.source.contains(".json"),
                "{}: source does not name a document: {}",
                e.id,
                e.source
            );
            assert!(
                e.source.chars().any(|c| c.is_ascii_digit()),
                "{}: source carries no number: {}",
                e.id,
                e.source
            );
            if e.estimate {
                assert!(
                    e.source.contains("ESTIMATE"),
                    "{}: an estimate must say so: {}",
                    e.id,
                    e.source
                );
            }
        }
        // Ids are unique, so a lookup cannot silently pick the wrong row.
        let mut ids: Vec<&str> = EVIDENCE.iter().chain(RULES).map(|e| e.id).collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n, "duplicate evidence ids");
        // The model's lookups resolve.
        for id in [
            "work-1080p60-gpu",
            "work-1080p60-cpu",
            "work-4k60-gpu",
            "work-1440p60-gpu",
            "canvas-4k-shared-ring",
        ] {
            assert!(value(id).is_finite(), "{id} must resolve");
        }
    }

    #[test]
    fn the_tiers_are_pixel_rate_classes() {
        assert_eq!(tier(1920, 1080, 60), Tier::Sd);
        assert_eq!(tier(1280, 720, 60), Tier::Sd);
        assert_eq!(tier(2560, 1440, 60), Tier::Medium);
        assert_eq!(tier(3840, 2160, 30), Tier::High);
        assert_eq!(tier(3840, 2160, 60), Tier::Extreme);
        // 1080p120 moves the same pixels per second as 4K30, so it lands in the same class: the
        // model asks about pixels, not about a resolution label.
        assert_eq!(tier(1920, 1080, 120), Tier::High);
        assert_eq!(tier(2560, 1440, 30), Tier::Sd);
    }

    #[test]
    fn encoders_are_classified_by_name() {
        assert_eq!(encoder_class("h264_nvenc"), EncoderClass::Nvenc);
        assert_eq!(encoder_class("hevc_nvenc"), EncoderClass::Nvenc);
        assert_eq!(encoder_class("libx264"), EncoderClass::Software);
        assert_eq!(encoder_class("libsvtav1"), EncoderClass::Software);
        assert_eq!(encoder_class("h264_amf"), EncoderClass::OtherHardware);
        assert_eq!(encoder_class("h264_qsv"), EncoderClass::OtherHardware);
        assert_eq!(encoder_class("hevc_d3d12va"), EncoderClass::OtherHardware);
    }

    #[test]
    fn adapter_classes_come_from_the_name() {
        assert_eq!(ge4070().adapter_class(), AdapterClass::Rtx4070TiSuper);
        assert_eq!(ge2070().adapter_class(), AdapterClass::Rtx2070Super);
        assert_eq!(generic().adapter_class(), AdapterClass::Generic);
        assert_eq!(cpu().adapter_class(), AdapterClass::Software);
        assert_eq!(amd().adapter_class(), AdapterClass::Generic);
        assert_eq!(
            HardwareFacts::unknown().adapter_class(),
            AdapterClass::Generic,
            "no facts is the same as an unmeasured adapter, never Ok"
        );
    }
}
