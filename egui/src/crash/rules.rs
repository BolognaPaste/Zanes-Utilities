//! The built-in rule tables: exception codes, module names and log patterns. Wording and patterns are the same as in
//! the Electron app's crash-core.js.

use std::sync::LazyLock;

use regex::bytes::{Regex, RegexBuilder};

use super::Severity;

/// What an exception code means and what to try.
pub struct Exception {
    pub title: &'static str,
    pub why: &'static str,
    pub try_this: &'static str,
}

const fn ex(title: &'static str, why: &'static str, try_this: &'static str) -> Exception {
    Exception { title, why, try_this }
}

/// Keyed by the code as eight upper-case hex digits.
static EXCEPTIONS: &[(&str, Exception)] = &[
    (
        "C0000005",
        ex(
            "Access violation",
            "The game read or wrote memory it was not allowed to touch (bad pointer, freed object, or corrupt data).",
            "Verify game files, disable mods and overlays, update GPU drivers. If it happens in several games, test your RAM.",
        ),
    ),
    (
        "C000001D",
        ex(
            "Illegal instruction",
            "The CPU met an instruction it cannot run. Usually a build needing newer CPU features, or corrupted code in memory.",
            "Check the CPU requirements, undo CPU overclock/undervolt, verify game files.",
        ),
    ),
    (
        "C0000094",
        ex(
            "Divide by zero",
            "A bug in game or mod code divided a number by zero.",
            "Update the game and mods, or disable recently added mods.",
        ),
    ),
    (
        "C0000096",
        ex(
            "Privileged instruction",
            "Code tried to run an instruction only the OS may run, often from corrupted memory or a broken copy-protection wrapper.",
            "Verify files; remove cracked/patched executables; test RAM.",
        ),
    ),
    (
        "C00000FD",
        ex(
            "Stack overflow",
            "Runaway recursion or a huge call chain used up the stack. Nearly always a game or mod bug.",
            "Remove or update recent mods; send the dump to the developer.",
        ),
    ),
    (
        "C0000409",
        ex(
            "Stack buffer overrun / fail-fast",
            "The program detected memory corruption or deliberately aborted itself.",
            "Disable mods and overlays, verify files, update drivers, test RAM if it repeats.",
        ),
    ),
    (
        "C0000374",
        ex(
            "Heap corruption",
            "The memory allocator found a corrupted heap: a buffer overflow or double free happened earlier.",
            "Disable mods, injectors and overlays; verify files; test RAM.",
        ),
    ),
    (
        "C0000006",
        ex(
            "In-page error (file read failed)",
            "Windows could not read part of a file mapped into memory. Often a failing drive, disconnected disk, or corrupt install.",
            "Check drive health (SMART, chkdsk) and reinstall the game on a healthy drive.",
        ),
    ),
    (
        "C0000017",
        ex(
            "Out of memory",
            "A memory allocation failed because none was available.",
            "Close other apps, enlarge the page file, lower texture settings. 32-bit games top out near 2-4 GB.",
        ),
    ),
    (
        "C0000008",
        ex(
            "Invalid handle",
            "The game used a closed or invalid system handle. Often a bug or a conflicting hook.",
            "Disable overlays and third-party tools, update the game.",
        ),
    ),
    (
        "C0000420",
        ex(
            "Assertion failure",
            "A built-in sanity check in the game failed.",
            "Verify files, disable mods, send the dump to the developer.",
        ),
    ),
    (
        "C0000135",
        ex(
            "DLL not found",
            "A required DLL is missing.",
            "Install the latest Visual C++ Redistributables and DirectX runtime, then verify game files.",
        ),
    ),
    (
        "C000007B",
        ex(
            "Bad image format",
            "A 32-bit/64-bit DLL mismatch, or a corrupt DLL.",
            "Reinstall the Visual C++ Redistributables (x86 and x64) and verify game files.",
        ),
    ),
    (
        "C0000142",
        ex(
            "DLL initialization failed",
            "A DLL failed to start, often due to a missing runtime or a conflicting program.",
            "Reinstall the Visual C++ Redistributables; close overlays and security tools.",
        ),
    ),
    (
        "80000003",
        ex(
            "Breakpoint / deliberate abort",
            "The program stopped itself on purpose, usually after detecting an unrecoverable internal error.",
            "Check the game log next to this dump for the reason it aborted.",
        ),
    ),
    (
        "E06D7363",
        ex(
            "Unhandled C++ exception",
            "The game threw an error nothing caught (for example out of memory or a bad file).",
            "Check the game log; verify files; disable mods.",
        ),
    ),
    (
        "E0434352",
        ex(
            "Unhandled .NET exception",
            "A managed (.NET/Unity/Mono) exception went uncaught.",
            "Check the game or mod log for the exception name; update or remove mods.",
        ),
    ),
    (
        "887A0005",
        ex(
            "GPU device removed",
            "The graphics card or driver dropped out (crash, power, overheating, or driver timeout).",
            "Clean-install the GPU driver, lower overclocks, check temperatures and power supply.",
        ),
    ),
    (
        "887A0006",
        ex(
            "GPU device hung",
            "The GPU stopped responding and Windows reset it.",
            "Clean-install the GPU driver, lower overclocks, check temperatures.",
        ),
    ),
    (
        "887A0007",
        ex("GPU driver reset", "The graphics driver was reset mid-game.", "Update or clean-install the GPU driver; check temperatures."),
    ),
    (
        "887A0020",
        ex(
            "GPU driver internal error",
            "The graphics driver reported an internal error.",
            "Clean-install the GPU driver; try a different driver version.",
        ),
    ),
];

/// Looks up an exception code given as eight upper-case hex digits, e.g. `"C0000005"`.
pub fn exception(code_hex: &str) -> Option<&'static Exception> {
    EXCEPTIONS.iter().find(|(code, _)| *code == code_hex).map(|(_, e)| e)
}

/// What kind of software a module belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleKind {
    Gpu,
    Overlay,
    Audio,
    Runtime,
}

impl ModuleKind {
    /// The label shown in the call stack table.
    pub fn label(self) -> &'static str {
        match self {
            Self::Gpu => "Graphics driver",
            Self::Overlay => "Overlay / anti-cheat",
            Self::Audio => "Audio",
            Self::Runtime => "Windows / runtime",
        }
    }
}

/// A module-name pattern and what a match means.
pub struct ModuleRule {
    pub re: Regex,
    pub kind: ModuleKind,
    pub title: &'static str,
    pub why: &'static str,
    pub try_this: &'static str,
}

/// A log-line pattern and what a match means.
pub struct TextRule {
    pub re: Regex,
    pub severity: Severity,
    pub title: &'static str,
    pub why: &'static str,
    pub try_this: &'static str,
}

/// Compiles a pattern the way the original JavaScript `/.../i` ran it: ASCII-only classes and case folding.
/// Matching on bytes lets `.` cross any character without Unicode tables.
fn pattern(source: &str) -> Regex {
    RegexBuilder::new(source).case_insensitive(true).unicode(false).build().expect("built-in pattern compiles")
}

pub static MODULE_RULES: LazyLock<Vec<ModuleRule>> = LazyLock::new(|| {
    let rule = |re: &str, kind, title, why, try_this| ModuleRule { re: pattern(re), kind, title, why, try_this };
    vec![
        rule(
            r"nvwgf2um|nvlddmkm|nvd3dum|nvoglv|nvcuda",
            ModuleKind::Gpu,
            "Crash inside the NVIDIA graphics driver",
            "The faulting code is in the NVIDIA driver, so the driver, GPU stability, or a bad request from the game is involved.",
            "Clean-install the latest driver (DDU in safe mode), remove GPU overclocks, check temperatures.",
        ),
        rule(
            r"atidxx|amdxx|aticfx|amdvlk|atio6axx|amdgfx",
            ModuleKind::Gpu,
            "Crash inside the AMD graphics driver",
            "The faulting code is in the AMD driver, so the driver, GPU stability, or a bad request from the game is involved.",
            "Clean-install the latest driver, remove GPU overclocks and undervolts, check temperatures.",
        ),
        rule(
            r"igd\w*umd|ig9icd|igxelpicd|igdrcl|igc64",
            ModuleKind::Gpu,
            "Crash inside the Intel graphics driver",
            "The faulting code is in the Intel integrated-graphics driver.",
            "Update the Intel graphics driver; if you have a dedicated GPU, make sure the game uses it.",
        ),
        rule(
            r"gameoverlayrenderer|discordhook|rtsshooks|nahimic|reshade|medal|graphics-hook|nvspcap|overwolf|afterburner|steamoverlay|fraps|bandicam",
            ModuleKind::Overlay,
            "Overlay or injected hook module",
            "A capture/overlay/injector DLL is loaded in the game process. These hook into rendering and commonly cause crashes.",
            "Turn off Steam/Discord/GeForce overlays, Afterburner/RTSS, ReShade and similar tools, then test again.",
        ),
        rule(
            r"easyanticheat|beclient|battleye|vgk|faceit|equ8|xigncode",
            ModuleKind::Overlay,
            "Anti-cheat module involved",
            "An anti-cheat module is loaded. Conflicts with security software, drivers or injected tools can crash it.",
            "Repair the anti-cheat from the game launcher, close overlay and monitoring tools, add exclusions in your antivirus.",
        ),
        rule(
            r"xaudio|audioses|wasapi|fmod|wwise|dsound|nahimic|realtek",
            ModuleKind::Audio,
            "Audio library or driver involved",
            "The faulting code is in an audio component.",
            "Update audio drivers, switch the default playback device, disable audio enhancements (Nahimic, Sonic Studio).",
        ),
        rule(
            r"^(ntdll|kernelbase|kernel32|ucrtbase|msvcrt|vcruntime\d*|msvcp\d*|combase|rpcrt4)\.dll$",
            ModuleKind::Runtime,
            "Crash reported by a Windows or C++ runtime library",
            "The failure surfaced inside a system library, which usually means the game passed it bad data. The real culprit is further up the call stack, so the exception code matters more here.",
            "Rely on the exception finding above, and check the game log for the step before the crash.",
        ),
    ]
});

pub static TEXT_RULES: LazyLock<Vec<TextRule>> = LazyLock::new(|| {
    use Severity::{High, Low, Medium};
    let rule = |re: &str, severity, title, why, try_this| TextRule { re: pattern(re), severity, title, why, try_this };
    vec![
        rule(
            r"out of memory|outofmemoryerror|bad_alloc|not enough memory|insufficient memory|VK_ERROR_OUT_OF_(HOST|DEVICE)_MEMORY|failed to allocate",
            High,
            "Out of memory",
            "The game or GPU ran out of memory.",
            "Close other apps, raise the page file, lower texture quality and resolution, remove memory-heavy mods.",
        ),
        rule(
            r"DXGI_ERROR_DEVICE_(REMOVED|HUNG|RESET)|device (was )?removed|gpu (crash|hang)|VK_ERROR_DEVICE_LOST|display driver stopped responding|device lost|nvlddmkm",
            High,
            "GPU crash or driver reset",
            "The graphics card or driver stopped responding and was reset.",
            "Clean-install the GPU driver, lower overclocks, check temperatures and PSU headroom.",
        ),
        rule(
            r"access violation|EXCEPTION_ACCESS_VIOLATION|0xC0000005|SIGSEGV|segmentation fault|signal 11",
            High,
            "Memory access violation",
            "The game touched memory it should not have (bad pointer or corrupt data).",
            "Verify files, disable mods and overlays, update drivers, test RAM if it recurs.",
        ),
        rule(
            r"stack overflow|StackOverflowError|0xC00000FD",
            High,
            "Stack overflow",
            "Runaway recursion exhausted the stack, usually a game or mod bug.",
            "Remove or update recent mods; report it to the developer.",
        ),
        rule(
            r"heap corruption|0xC0000374|double free|corrupted (double-linked|size)|free\(\): invalid",
            High,
            "Heap corruption",
            "Memory was corrupted earlier and the allocator caught it.",
            "Disable mods, injectors and overlays; verify files; test RAM.",
        ),
        rule(
            r"NullPointerException|NullReferenceException|attempt to (index|call|read) .*nil|null pointer|nullptr",
            Medium,
            "Null reference in game, script or mod code",
            "Code used something that did not exist. Typical of mod or script bugs.",
            "Disable the most recently added mod, update mods to match the game version.",
        ),
        rule(
            r"NoSuchMethodError|NoClassDefFoundError|ClassNotFoundException|mixin (apply|transformation)|InvalidInjectionException|incompatible mod|duplicate mod|missing (required )?dependenc|requires mod|mod(s)? (conflict|incompatible)",
            Medium,
            "Mod conflict or mismatched mod versions",
            "A mod depends on something missing or clashes with another mod or the game version.",
            "Update all mods and loaders together; remove mods one at a time (or halve the list) to find the culprit.",
        ),
        rule(
            r"could not load library|failed to load .*\.dll|dll (was )?not found|missing .*\.dll|0xC0000135|0xC000007B|vcruntime\d*.*(not found|missing)|msvcp\d+.*(not found|missing)",
            Medium,
            "Missing or broken DLL / runtime",
            "A required library could not be loaded.",
            "Install the latest Visual C++ Redistributables (x86 and x64) and DirectX runtime; verify game files.",
        ),
        rule(
            r"assertion failed|assert(ion)? failure|check failed|ensure condition failed",
            Medium,
            "Assertion failure",
            "A sanity check inside the game failed.",
            "Verify files, disable mods, report it to the developer with the log.",
        ),
        rule(
            r"no space left|disk full|i/o error|cannot read file|failed to (open|read) .*(pak|archive|bundle|asset)|corrupt(ed)? (file|data|archive|pak|save)|crc (check|mismatch)|checksum mismatch",
            Medium,
            "Corrupt or unreadable game files",
            "The game could not read some of its data, from a bad install or a failing or full drive.",
            "Verify or reinstall the game, check drive health and free space.",
        ),
        rule(
            r"unsupported (gpu|graphics|directx|opengl)|no suitable (gpu|graphics)|directx 1\d.*(not supported|required)|requires (a )?(gpu|graphics)|outdated (gpu )?driver|driver.*out of date",
            Medium,
            "Unsupported or outdated graphics hardware/driver",
            "The game reported that your GPU or graphics API does not meet a requirement.",
            "Update the GPU driver and check the game's system requirements.",
        ),
        rule(
            r"failed to compile shader|shader.*(compile|compilation).*(error|fail)",
            Low,
            "Shader compilation error",
            "A graphics shader failed to build, often a driver issue or a stale shader cache.",
            "Delete the game's shader cache and update the GPU driver.",
        ),
        rule(
            r"timed out|not responding|watchdog|hang detected|hung",
            Low,
            "Hang or timeout before the crash",
            "The game froze or a task timed out shortly before closing.",
            "Look at what happened just before this line; check for drive, network or GPU stalls.",
        ),
    ]
});

/// Lines worth showing under "Key lines" in a log.
pub static KEY_LINE: LazyLock<Regex> = LazyLock::new(|| pattern(r"fatal|exception|caused by|crash|error"));

/// The first module rule a module name matches.
pub fn module_rule(name: &str) -> Option<&'static ModuleRule> {
    MODULE_RULES.iter().find(|r| r.re.is_match(name.as_bytes()))
}

/// The first overlay or anti-cheat rule a module name matches.
pub fn overlay_rule(name: &str) -> Option<&'static ModuleRule> {
    MODULE_RULES.iter().find(|r| r.kind == ModuleKind::Overlay && r.re.is_match(name.as_bytes()))
}

/// The last path segment of a Windows or POSIX path.
pub fn base_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}
