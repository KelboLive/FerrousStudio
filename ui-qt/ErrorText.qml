pragma Singleton
import QtQuick

// Turns engine error text into the sentence a person reads (owner usability
// pass: "these errors ... need some simplification; people are not going to
// understand").
//
// The engine's own strings are written for a log: device ids, Windows paths,
// hex handles and a colon-chain of causes. The UI rules are:
//
//   * the machine detail (path, handle, output id) never reaches a toast or the
//     status rail; it stays in Diagnostics and in the raw Event log;
//   * a recognised failure gets a plain sentence AND the next step that
//     actually applies to it — no generic "something went wrong";
//   * anything else is cleaned, not rewritten: prefixes stripped, paths and
//     handles removed, first sentence only, a full stop. We never invent a
//     cause or a fix we cannot name.
//
// Call sites: Main.qml (event toast), StatusBar.qml (last error). The raw string
// is always passed on unchanged wherever it is needed (tooltips, Diagnostics,
// Accessible.description).
QtObject {
    id: root

    // Long engine strings become one sentence; longer than this is detail.
    readonly property int maxChars: 150

    function clean(text) {
        var t = String(text)
        t = t.replace(/\s*\(path [^)]*\)/gi, "")
        t = t.replace(/\s*\((?:output|display|device|handle) 0x[0-9a-f]+\)/gi, "")
        t = t.replace(/\s*\(0x[0-9a-f]+\)/gi, "")
        // Absolute paths in parentheses: "(C:\Users\...)" — never UI copy.
        t = t.replace(/\s*\([A-Za-z]:\\[^)]*\)/g, "")
        t = t.replace(/\s*\([^)]*\\[^)]*\)/g, "")
        t = t.replace(/\s+/g, " ").trim()
        return t
    }

    function sentence(text) {
        var t = root.clean(text)
        if (t === "")
            return ""
        // First sentence only; a cause-chain goes to Diagnostics.
        var cut = t.search(/[.!?]\s/)
        if (cut > 0)
            t = t.substring(0, cut + 1)
        if (!/[.!?]$/.test(t))
            t += "."
        if (t.length > root.maxChars)
            t = t.substring(0, root.maxChars - 1).replace(/[,;:\s]+$/, "") + "\u2026"
        return t.charAt(0).toUpperCase() + t.substring(1)
    }

    // "Output: rest": a source/output name prefixes many engine events. Keep it,
    // translate the rest, unless the prefix itself is the whole message.
    function splitPrefix(text) {
        var t = root.clean(text)
        var idx = t.indexOf(": ")
        if (idx > 0 && idx <= 64) {
            var head = t.substring(0, idx)
            if (!/(device not found|failed|could not|error|unavailable)/i.test(head))
                return { prefix: head, rest: t.substring(idx + 2) }
        }
        return { prefix: "", rest: t }
    }

    function human(raw) {
        if (raw === undefined || raw === null || String(raw).trim() === "")
            return ""

        var parts = splitPrefix(raw)
        var prefix = parts.prefix !== "" ? parts.prefix + ": " : ""
        var t = parts.rest

        // Another Ferrous window holding the profile: a real state, not a fault.
        if (/another ferrous qt window has the profile open/i.test(t))
            return "Ferrous Studio is already open with this profile. Changes made here will not be saved."

        // Camera: "device not found: camera \"Phone\" (path ...)"
        var m = t.match(/device not found:\s*camera\s*"([^"]*)"/i)
        if (m)
            return prefix + "Camera " + m[1]
                   + " is not available. Reconnect it or choose another camera."

        // Display: "device not found: display FIXTURE-GONE (path ...)"
        m = t.match(/device not found:\s*display\s+(\S+)/i)
        if (m)
            return prefix + "Display " + m[1]
                   + " is not available. Reconnect it or choose another display."

        // Audio: "output device not found" / "input device not found"
        if (/output device not found/i.test(t))
            return prefix + "The audio output device is not available. Choose another in the Mixer."
        if (/input device not found/i.test(t))
            return prefix + "The audio input device is not available. Choose another in the Mixer."

        // Any other device miss, with no name to quote.
        if (/device not found/i.test(t))
            return prefix + "That device is not available. Choose another one in Properties."

        // Capture start failures: "DXGI capture failed to start: ..."
        m = t.match(/capture failed to start[:\s]*(.*)$/i)
        if (m)
            return prefix + "Screen capture could not start."
                   + (m[1] !== "" ? " " + sentence(m[1]) : "")
                   + " Close the game or app that may be holding the display, then try again."

        // Encoder failures: "NVENC ... failed/unavailable ..."
        if (/(nvenc|encoder)/i.test(t) && /(fail|unavailable|not available|error)/i.test(t))
            return prefix + "The video encoder is not available. Recording will fall back to the CPU encoder."

        // Disk / write failures: "No space left on device", "failed to write"
        if (/(no space|disk full|failed to write|access is denied|permission denied)/i.test(t))
            return prefix + "The recording could not be written. Check the output folder and free disk space."

        // FFmpeg and other tool errors keep their lead but lose the chain.
        return prefix + sentence(t)
    }

    // The engine text as-is, for tooltips and screen readers that want it.
    function details(raw) {
        return raw === undefined || raw === null ? "" : String(raw)
    }
}
