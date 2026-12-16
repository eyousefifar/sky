//! macOS backend (`macos`).
//!
//! Native capture, input, window info, control map and TCC permission checks
//! using direct framework FFI (CoreGraphics / ApplicationServices /
//! CoreFoundation + Objective-C runtime for NSWorkspace, AVFoundation and
//! ScreenCaptureKit). No extra crates are needed on the Mac.
//!
//! - Capture: ScreenCaptureKit `SCShareableContent` + `SCScreenshotManager`
//!   (macOS 14+) with a CoreGraphics `CGDisplayCreateImage` fallback for older
//!   macOS or when ScreenCaptureKit fails. Both produce a PNG [`Frame`] via
//!   `Frame::from_rgba`. Screen Recording TCC permission is preflighted and
//!   denied captures return an explicit `Permission` error.
//! - Input: CGEvent mouse/keyboard/scroll/Unicode typing gated on Accessibility
//!   TCC (`AXIsProcessTrusted`). Chords use the closed grammar from
//!   `sky_core::validate_chord` mapped to macOS virtual key codes (`primary` and
//!   `meta` are Command on macOS). `open_app` uses the closed `canonical_app`
//!   allowlist and launches via `/usr/bin/open` (bundle names or well-known
//!   folders), never a shell.
//! - Control map: AXUIElement focused app/window BFS with bounded nodes/depth/
//!   time, role allowlist, window-parent check, z-order hit test, title/
//!   description labels only (never AXValue / secure fields), and redaction/
//!   bounds normalization through `ControlMap::from_snapshot`.
//! - Coordinates: model/control coordinates stay 0..1000 top-left relative to
//!   the primary display (`CGMainDisplayID` / `CGDisplayBounds`). Quartz/CGEvent
//!   and AX coordinates are top-left origin (y down), so mapping uses
//!   `DisplayGeometry::norm_to_os(..., false)`; passing `true` is the AppKit
//!   bottom-left convention and would mirror y for CGEvent.
//!
//! Unverified on real Mac hardware in this Linux workspace: compilation is
//! checked with `cargo check/clippy --target aarch64-apple-darwin`; runtime
//! smoke (TCC prompts, ScreenCaptureKit capture, AX tree, CGEvent injection)
//! must be run on Mac hardware (see `docs/open-questions.md` OQ-PLAT-3).

use crate::controls::{
    clean_name, ControlMap, ControlRole, ControlSnapshot, RawControl, MAX_SNAPSHOT_CONTROLS,
};
use crate::geometry::DisplayGeometry;
use crate::traits::{
    ClickKind, Frame, PermissionState, Permissions, PlatformDriver, RectPx, WindowInfo,
};
use sky_core::{canonical_app, SkyError};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::mem;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// C ABI types and constants
// ---------------------------------------------------------------------------

type CfTypeRef = *const c_void;
type CfStringRef = *const c_void;
type CfArrayRef = *const c_void;
type CfDictionaryRef = *const c_void;
type CgDirectDisplayId = u32;
type CgImageRef = *mut c_void;
type CgColorSpaceRef = *mut c_void;
type CgContextRef = *mut c_void;
type AxUiElementRef = *mut c_void;

const CF_UTF8: u32 = 0x0800_0100;
const CF_NUMBER_SINT64: i32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CgSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CgRect {
    origin: CgPoint,
    size: CgSize,
}

const KCG_HID_EVENT_TAP: u32 = 0;
const CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const CG_EVENT_MOUSE_MOVED: u32 = 5;
const CG_MOUSE_BUTTON_LEFT: u32 = 0;
const CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;

const CG_EVENT_FLAG_MASK_SHIFT: u64 = 1 << 17;
const CG_EVENT_FLAG_MASK_CONTROL: u64 = 1 << 18;
const CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 1 << 19;
const CG_EVENT_FLAG_MASK_COMMAND: u64 = 1 << 20;

const CG_WINDOW_LIST_ON_SCREEN_ONLY: u32 = 1 << 0;
const CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
const CG_NULL_WINDOW_ID: u32 = 0;

const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
const K_AX_VALUE_CG_POINT: u32 = 1;
const K_AX_VALUE_CG_SIZE: u32 = 2;

const RTLD_NOW: c_int = 2;

// ---------------------------------------------------------------------------
// FFI declarations (linked system frameworks)
// ---------------------------------------------------------------------------

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: CfTypeRef);
    fn CFRetain(cf: CfTypeRef) -> CfTypeRef;
    fn CFEqual(a: CfTypeRef, b: CfTypeRef) -> u8;
    fn CFGetTypeID(cf: CfTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetValue(value: CfTypeRef) -> u8;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> CfStringRef;
    fn CFStringGetLength(string: CfStringRef) -> isize;
    fn CFStringGetCString(
        string: CfStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFArrayGetCount(array: CfArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CfArrayRef, index: isize) -> *const c_void;
    fn CFDictionaryGetValue(dict: CfDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: CfTypeRef, number_type: i32, value: *mut c_void) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> CgDirectDisplayId;
    fn CGDisplayBounds(display: CgDirectDisplayId) -> CgRect;
    fn CGDisplayPixelsWide(display: CgDirectDisplayId) -> usize;
    fn CGDisplayPixelsHigh(display: CgDirectDisplayId) -> usize;
    fn CGDisplayCreateImage(display: CgDirectDisplayId) -> CgImageRef;
    fn CGPreflightScreenCaptureAccess() -> u8;
    fn CGWarpMouseCursorPosition(point: CgPoint) -> i32;
    fn CGEventCreate(source: *mut c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *mut c_void) -> CgPoint;
    fn CGEventCreateMouseEvent(
        source: *mut c_void,
        mouse_type: u32,
        mouse_cursor_position: CgPoint,
        mouse_button: u32,
    ) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(
        source: *mut c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent(
        source: *mut c_void,
        units: u32,
        wheel_count: u32,
        ...
    ) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventKeyboardSetUnicodeString(event: *mut c_void, length: usize, string: *const u16);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CfArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CfDictionaryRef, rect: *mut CgRect) -> u8;
    fn CGImageGetWidth(image: CgImageRef) -> usize;
    fn CGImageGetHeight(image: CgImageRef) -> usize;
    fn CGImageRetain(image: CgImageRef) -> CgImageRef;
    fn CGImageRelease(image: CgImageRef);
    fn CGColorSpaceCreateDeviceRGB() -> CgColorSpaceRef;
    fn CGColorSpaceRelease(space: CgColorSpaceRef);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CgColorSpaceRef,
        bitmap_info: u32,
    ) -> CgContextRef;
    fn CGContextRelease(context: CgContextRef);
    fn CGContextDrawImage(context: CgContextRef, rect: CgRect, image: CgImageRef);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> AxUiElementRef;
    fn AXUIElementGetPid(element: AxUiElementRef, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(element: AxUiElementRef, timeout: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: AxUiElementRef,
        attribute: CfStringRef,
        value: *mut CfTypeRef,
    ) -> i32;
    fn AXUIElementCopyAttributeValues(
        element: AxUiElementRef,
        attribute: CfStringRef,
        start: isize,
        count: isize,
        values: *mut CfArrayRef,
    ) -> i32;
    fn AXUIElementCopyElementAtPosition(
        application: AxUiElementRef,
        x: f32,
        y: f32,
        element: *mut AxUiElementRef,
    ) -> i32;
    fn AXUIElementGetTypeID() -> usize;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CfTypeRef, value_type: u32, value_ptr: *mut c_void) -> u8;
}

extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
}

#[link(name = "objc")]
extern "C-unwind" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_retain(obj: *mut c_void) -> *mut c_void;
    fn objc_release(obj: *mut c_void);
    static _NSConcreteGlobalBlock: BlockClass;
}

// ---------------------------------------------------------------------------
// RAII helpers
// ---------------------------------------------------------------------------

/// Owned CoreFoundation value released with `CFRelease`.
struct CfOwned(CfTypeRef);

impl CfOwned {
    unsafe fn from_create(ptr: CfTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    unsafe fn retain(ptr: CfTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(CFRetain(ptr)))
        }
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

/// Owned Objective-C object released with `objc_release`.
struct ObjGuard(*mut c_void);

impl ObjGuard {
    unsafe fn new(obj: *mut c_void) -> Self {
        Self(obj)
    }
}

impl Drop for ObjGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { objc_release(self.0) };
        }
    }
}

/// Owned `CGImageRef` released with `CGImageRelease`.
struct ImageGuard(CgImageRef);

impl ImageGuard {
    unsafe fn new(image: CgImageRef) -> Self {
        Self(image)
    }
}

impl Drop for ImageGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGImageRelease(self.0) };
        }
    }
}

/// Balanced `objc_autoreleasePoolPush` / `Pop` for temporary ObjC objects.
struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn push() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

// ---------------------------------------------------------------------------
// Objective-C runtime helpers
// ---------------------------------------------------------------------------

unsafe fn msg0_obj(obj: *mut c_void, sel: &CStr) -> *mut c_void {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> *mut c_void =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s)
}

unsafe fn msg2_obj(obj: *mut c_void, sel: &CStr, a: *mut c_void, b: *mut c_void) -> *mut c_void {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) -> *mut c_void = mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s, a, b)
}

unsafe fn msg_obj_at_index(obj: *mut c_void, sel: &CStr, index: usize) -> *mut c_void {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s, index)
}

unsafe fn msg0_usize(obj: *mut c_void, sel: &CStr) -> usize {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> usize =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s)
}

unsafe fn msg0_i32(obj: *mut c_void, sel: &CStr) -> i32 {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> i32 =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s)
}

unsafe fn msg0_u32(obj: *mut c_void, sel: &CStr) -> u32 {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> u32 =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s)
}

unsafe fn msg_cstr(obj: *mut c_void, sel: &CStr) -> *const c_char {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void) -> *const c_char =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s)
}

unsafe fn msg_void_ptr(obj: *mut c_void, sel: &CStr, arg: *mut c_void) {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void) =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s, arg);
}

unsafe fn msg_void_usize(obj: *mut c_void, sel: &CStr, arg: usize) {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, usize) =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s, arg);
}

unsafe fn msg_void_bool(obj: *mut c_void, sel: &CStr, arg: bool) {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, bool) =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s, arg);
}

unsafe fn msg_void_3ptr(
    obj: *mut c_void,
    sel: &CStr,
    a: *mut c_void,
    b: *mut c_void,
    c: *mut c_void,
) {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) = mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s, a, b, c);
}

unsafe fn msg_bool_sel(obj: *mut c_void, sel: &CStr, arg_sel: &CStr) -> bool {
    let s = sel_registerName(sel.as_ptr());
    let a = sel_registerName(arg_sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void) -> bool =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s, a)
}

unsafe fn nsstring_to_rust(string: *mut c_void, max_chars: usize) -> Option<String> {
    if string.is_null() {
        return None;
    }
    let ptr = msg_cstr(string, c"UTF8String");
    if ptr.is_null() {
        return None;
    }
    let s = CStr::from_ptr(ptr).to_string_lossy();
    let trimmed: String = s.chars().take(max_chars).collect();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn ensure_framework(path: &CStr, slot: &OnceLock<bool>) -> bool {
    *slot.get_or_init(|| unsafe { !dlopen(path.as_ptr(), RTLD_NOW).is_null() })
}

fn appkit_loaded() -> bool {
    static SLOT: OnceLock<bool> = OnceLock::new();
    ensure_framework(c"/System/Library/Frameworks/AppKit.framework/AppKit", &SLOT)
}

fn avfoundation_loaded() -> bool {
    static SLOT: OnceLock<bool> = OnceLock::new();
    ensure_framework(
        c"/System/Library/Frameworks/AVFoundation.framework/AVFoundation",
        &SLOT,
    )
}

fn screencapturekit_loaded() -> bool {
    static SLOT: OnceLock<bool> = OnceLock::new();
    ensure_framework(
        c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit",
        &SLOT,
    )
}

// ---------------------------------------------------------------------------
// CoreFoundation string helpers
// ---------------------------------------------------------------------------

fn cf_string_new_cstr(cstr: &CStr) -> Option<CfOwned> {
    unsafe {
        CfOwned::from_create(CFStringCreateWithCString(
            ptr::null(),
            cstr.as_ptr(),
            CF_UTF8,
        ))
    }
}

unsafe fn cf_string_to_rust(value: CfTypeRef, max_utf16: isize) -> Option<String> {
    if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
        return None;
    }
    let len = CFStringGetLength(value);
    if len <= 0 || len > max_utf16 {
        return None;
    }
    let cap = len.checked_mul(4)?.checked_add(1)?;
    let mut buf = vec![0u8; usize::try_from(cap).ok()?];
    if CFStringGetCString(value, buf.as_mut_ptr() as *mut c_char, cap, CF_UTF8) == 0 {
        return None;
    }
    let cstr = CStr::from_ptr(buf.as_ptr() as *const c_char);
    let s = cstr.to_string_lossy().into_owned();
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

unsafe fn cf_bool_value(value: CfTypeRef) -> Option<bool> {
    if value.is_null() || CFGetTypeID(value) != CFBooleanGetTypeID() {
        return None;
    }
    Some(CFBooleanGetValue(value) != 0)
}

unsafe fn cf_i64(value: CfTypeRef) -> Option<i64> {
    if value.is_null() || CFGetTypeID(value) != CFNumberGetTypeID() {
        return None;
    }
    let mut out: i64 = 0;
    if CFNumberGetValue(
        value,
        CF_NUMBER_SINT64,
        (&mut out as *mut i64).cast::<c_void>(),
    ) != 0
    {
        Some(out)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Geometry / display
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct PrimaryDisplay {
    id: CgDirectDisplayId,
    geometry: DisplayGeometry,
}

fn primary_display() -> Result<PrimaryDisplay, SkyError> {
    unsafe {
        let id = CGMainDisplayID();
        let bounds = CGDisplayBounds(id);
        if !bounds.origin.x.is_finite()
            || !bounds.origin.y.is_finite()
            || !bounds.size.width.is_finite()
            || !bounds.size.height.is_finite()
            || bounds.size.width < 1.0
            || bounds.size.height < 1.0
        {
            return Err(SkyError::Unavailable(
                "macOS primary display has invalid bounds (no active GUI display?)".into(),
            ));
        }
        let pixels_w = CGDisplayPixelsWide(id);
        let pixels_h = CGDisplayPixelsHigh(id);
        let scale_x = if pixels_w > 0 {
            pixels_w as f64 / bounds.size.width
        } else {
            1.0
        };
        let scale_y = if pixels_h > 0 {
            pixels_h as f64 / bounds.size.height
        } else {
            1.0
        };
        let scale = if scale_x.is_finite() && scale_x > 0.0 {
            scale_x
        } else if scale_y.is_finite() && scale_y > 0.0 {
            scale_y
        } else {
            1.0
        };
        let mut geometry = DisplayGeometry::new(
            bounds.origin.x.round() as i32,
            bounds.origin.y.round() as i32,
            bounds.size.width.round().max(1.0) as u32,
            bounds.size.height.round().max(1.0) as u32,
            scale.clamp(0.5, 8.0) as f32,
        );
        geometry.name = format!("macos-{id}");
        Ok(PrimaryDisplay { id, geometry })
    }
}

fn validate_norm(nx: f32, ny: f32) -> Result<(), SkyError> {
    if nx.is_finite() && ny.is_finite() {
        Ok(())
    } else {
        Err(SkyError::Backend(format!(
            "non-finite normalized coordinate ({nx}, {ny})"
        )))
    }
}

/// Convert normalized top-left coordinates to Quartz global display
/// coordinates (origin top-left of the main display, y down). This is the
/// coordinate space used by CGEvent, CGWindowList and AXUIElement.
fn quartz_point(display: &DisplayGeometry, nx: f32, ny: f32) -> CgPoint {
    let (x, y) = display.norm_to_os(nx.clamp(0.0, 1000.0), ny.clamp(0.0, 1000.0), false);
    CgPoint { x, y }
}

// ---------------------------------------------------------------------------
// Keyboard/chord mapping
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacModifier {
    Command,
    Control,
    Shift,
    Alternate,
}

impl MacModifier {
    fn key_code(self) -> u16 {
        match self {
            MacModifier::Command => 55,
            MacModifier::Control => 59,
            MacModifier::Shift => 56,
            MacModifier::Alternate => 58,
        }
    }

    fn event_flag(self) -> u64 {
        match self {
            MacModifier::Command => CG_EVENT_FLAG_MASK_COMMAND,
            MacModifier::Control => CG_EVENT_FLAG_MASK_CONTROL,
            MacModifier::Shift => CG_EVENT_FLAG_MASK_SHIFT,
            MacModifier::Alternate => CG_EVENT_FLAG_MASK_ALTERNATE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MacChord {
    modifiers: Vec<MacModifier>,
    key_code: u16,
}

fn mac_modifier(name: &str) -> Result<MacModifier, SkyError> {
    match name {
        // `primary` follows macOS convention (Command) to match the
        // platform-aware parser (`LocalCommandParser::with_mac(true)`).
        "primary" | "meta" => Ok(MacModifier::Command),
        "ctrl" => Ok(MacModifier::Control),
        "shift" => Ok(MacModifier::Shift),
        "alt" => Ok(MacModifier::Alternate),
        other => Err(SkyError::Backend(format!("unknown modifier: {other}"))),
    }
}

/// macOS virtual key codes (ANSI layout) for the closed chord grammar.
fn mac_key_code(key: &str) -> Option<u16> {
    let code = match key {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "enter" => 36,
        "l" => 37,
        "j" => 38,
        "k" => 40,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => 48,
        "space" => 49,
        "backspace" => 51,
        "escape" => 53,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        "home" => 115,
        "pageup" => 116,
        "delete" => 117,
        "end" => 119,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return None,
    };
    Some(code)
}

fn parse_chord(chord: &str) -> Result<MacChord, SkyError> {
    sky_core::validate_chord(chord)
        .map_err(|e| SkyError::Backend(format!("invalid chord: {e}")))?;
    let trimmed = chord.trim();
    let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    let (key, mods) = parts
        .split_last()
        .ok_or_else(|| SkyError::Backend("invalid chord: empty".into()))?;
    let mut modifiers = Vec::with_capacity(mods.len());
    for m in mods {
        let modifier = mac_modifier(&m.to_ascii_lowercase())?;
        if modifiers.contains(&modifier) {
            return Err(SkyError::Backend(format!(
                "invalid chord: duplicate modifier ({chord})"
            )));
        }
        modifiers.push(modifier);
    }
    let key = key.to_ascii_lowercase();
    let key_code = mac_key_code(&key)
        .ok_or_else(|| SkyError::Backend(format!("unmapped macOS key: {key}")))?;
    Ok(MacChord {
        modifiers,
        key_code,
    })
}

fn scroll_notches(dy: i64) -> i32 {
    if dy == 0 {
        return 0;
    }
    let notches = ((dy.abs().saturating_add(119)) / 120).clamp(1, 25) as i32;
    if dy > 0 {
        notches
    } else {
        -notches
    }
}

// ---------------------------------------------------------------------------
// Permissions / TCC
// ---------------------------------------------------------------------------

fn screen_capture_granted() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() != 0 }
}

fn accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

fn ensure_accessibility() -> Result<(), SkyError> {
    if accessibility_trusted() {
        Ok(())
    } else {
        Err(SkyError::Permission(
            "macOS Accessibility permission is required (System Settings > Privacy & Security > Accessibility)"
                .into(),
        ))
    }
}

fn microphone_permission() -> PermissionState {
    if !avfoundation_loaded() {
        return PermissionState::Unknown;
    }
    unsafe {
        let _pool = AutoreleasePool::push();
        let cls = objc_getClass(c"AVCaptureDevice".as_ptr());
        if cls.is_null()
            || !msg_bool_sel(
                cls,
                c"respondsToSelector:",
                c"authorizationStatusForMediaType:",
            )
        {
            return PermissionState::Unknown;
        }
        let Some(media) = cf_string_new_cstr(c"soun") else {
            return PermissionState::Unknown;
        };
        let status = msg0_isize_with_arg(
            cls,
            c"authorizationStatusForMediaType:",
            media.0 as *mut c_void,
        );
        match status {
            0 => PermissionState::Unknown,    // NotDetermined
            1 | 2 => PermissionState::Denied, // Restricted / Denied
            3 => PermissionState::Granted,
            _ => PermissionState::Unknown,
        }
    }
}

unsafe fn msg0_isize_with_arg(obj: *mut c_void, sel: &CStr, arg: *mut c_void) -> isize {
    let s = sel_registerName(sel.as_ptr());
    let f: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void) -> isize =
        mem::transmute(objc_msgSend as unsafe extern "C-unwind" fn());
    f(obj, s, arg)
}

// ---------------------------------------------------------------------------
// ScreenCaptureKit (global blocks + completion slots)
// ---------------------------------------------------------------------------

#[repr(C)]
struct BlockClass {
    _private: [usize; 32],
}

#[repr(C)]
struct BlockDescriptor {
    reserved: usize,
    size: usize,
}

#[repr(C)]
struct BlockHeader {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: unsafe extern "C-unwind" fn(),
    descriptor: *const BlockDescriptor,
}

#[repr(C)]
struct GlobalBlock {
    header: BlockHeader,
}

// Global blocks are immutable and read-only; only the static completion
// slots mutate (protected by their own mutexes).
unsafe impl Sync for GlobalBlock {}

const BLOCK_IS_GLOBAL: i32 = 1 << 28;

static BLOCK_DESCRIPTOR: BlockDescriptor = BlockDescriptor {
    reserved: 0,
    size: mem::size_of::<BlockHeader>(),
};

static SC_CONTENT_BLOCK: GlobalBlock = GlobalBlock {
    header: BlockHeader {
        isa: ptr::addr_of!(_NSConcreteGlobalBlock) as *const c_void,
        flags: BLOCK_IS_GLOBAL,
        reserved: 0,
        invoke: unsafe {
            mem::transmute::<
                unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void),
                unsafe extern "C-unwind" fn(),
            >(sc_content_invoke)
        },
        descriptor: &BLOCK_DESCRIPTOR,
    },
};

static SC_IMAGE_BLOCK: GlobalBlock = GlobalBlock {
    header: BlockHeader {
        isa: ptr::addr_of!(_NSConcreteGlobalBlock) as *const c_void,
        flags: BLOCK_IS_GLOBAL,
        reserved: 0,
        invoke: unsafe {
            mem::transmute::<
                unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void),
                unsafe extern "C-unwind" fn(),
            >(sc_image_invoke)
        },
        descriptor: &BLOCK_DESCRIPTOR,
    },
};

static SC_CONTENT_RESULT: Mutex<Option<Result<usize, String>>> = Mutex::new(None);
static SC_CONTENT_CV: Condvar = Condvar::new();
static SC_IMAGE_RESULT: Mutex<Option<Result<usize, String>>> = Mutex::new(None);
static SC_IMAGE_CV: Condvar = Condvar::new();
static SC_DISABLED: AtomicBool = AtomicBool::new(false);
static CAPTURE_SERIAL: Mutex<()> = Mutex::new(());

unsafe fn objc_error_description(error: *mut c_void) -> String {
    if error.is_null() {
        return "unknown error".into();
    }
    let _pool = AutoreleasePool::push();
    let desc = msg0_obj(error, c"localizedDescription");
    if desc.is_null() {
        return "unknown error".into();
    }
    let ptr = msg_cstr(desc, c"UTF8String");
    if ptr.is_null() {
        return "unknown error".into();
    }
    let text: String = CStr::from_ptr(ptr)
        .to_string_lossy()
        .chars()
        .take(240)
        .collect();
    if text.trim().is_empty() {
        "unknown error".into()
    } else {
        text
    }
}

unsafe extern "C-unwind" fn sc_content_invoke(
    _block: *mut c_void,
    content: *mut c_void,
    error: *mut c_void,
) {
    let result = if !content.is_null() {
        objc_retain(content);
        Ok(content as usize)
    } else {
        Err(objc_error_description(error))
    };
    let mut slot = SC_CONTENT_RESULT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = Some(result);
    SC_CONTENT_CV.notify_all();
}

unsafe extern "C-unwind" fn sc_image_invoke(
    _block: *mut c_void,
    image: *mut c_void,
    error: *mut c_void,
) {
    let result = if !image.is_null() {
        CGImageRetain(image);
        Ok(image as usize)
    } else {
        Err(objc_error_description(error))
    };
    let mut slot = SC_IMAGE_RESULT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = Some(result);
    SC_IMAGE_CV.notify_all();
}

fn wait_completion(
    slot: &Mutex<Option<Result<usize, String>>>,
    cv: &Condvar,
    timeout: Duration,
    what: &str,
) -> Result<usize, (bool, String)> {
    let deadline = Instant::now() + timeout;
    let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
    loop {
        if let Some(result) = guard.take() {
            return result.map_err(|e| (false, e));
        }
        let now = Instant::now();
        if now >= deadline {
            return Err((
                true,
                format!(
                    "ScreenCaptureKit {what} timed out after {}ms",
                    timeout.as_millis()
                ),
            ));
        }
        let (next, wait) = cv
            .wait_timeout(guard, deadline - now)
            .unwrap_or_else(|p| p.into_inner());
        guard = next;
        if wait.timed_out() && guard.is_none() {
            return Err((
                true,
                format!(
                    "ScreenCaptureKit {what} timed out after {}ms",
                    timeout.as_millis()
                ),
            ));
        }
    }
}

unsafe fn cgimage_to_frame(image: CgImageRef) -> Result<Frame, SkyError> {
    if image.is_null() {
        return Err(SkyError::Backend(
            "macOS capture returned a null image".into(),
        ));
    }
    let width = CGImageGetWidth(image);
    let height = CGImageGetHeight(image);
    if width == 0 || height == 0 {
        return Err(SkyError::Backend(
            "macOS capture returned zero-dimension image".into(),
        ));
    }
    let width_u32 = u32::try_from(width)
        .map_err(|_| SkyError::Backend("macOS capture width out of range".into()))?;
    let height_u32 = u32::try_from(height)
        .map_err(|_| SkyError::Backend("macOS capture height out of range".into()))?;
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| SkyError::Backend("macOS capture row size overflow".into()))?;
    let total = bytes_per_row
        .checked_mul(height)
        .ok_or_else(|| SkyError::Backend("macOS capture buffer size overflow".into()))?;
    if total > 256 * 1024 * 1024 {
        return Err(SkyError::Backend(format!(
            "macOS capture frame too large ({width}x{height})"
        )));
    }
    let mut rgba = vec![0u8; total];
    let color_space = CGColorSpaceCreateDeviceRGB();
    if color_space.is_null() {
        return Err(SkyError::Backend(
            "macOS capture failed to create RGB color space".into(),
        ));
    }
    let ctx = CGBitmapContextCreate(
        rgba.as_mut_ptr().cast::<c_void>(),
        width,
        height,
        8,
        bytes_per_row,
        color_space,
        K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
    );
    CGColorSpaceRelease(color_space);
    if ctx.is_null() {
        return Err(SkyError::Backend(
            "macOS capture failed to create bitmap context".into(),
        ));
    }
    let rect = CgRect {
        origin: CgPoint { x: 0.0, y: 0.0 },
        size: CgSize {
            width: width as f64,
            height: height as f64,
        },
    };
    CGContextDrawImage(ctx, rect, image);
    CGContextRelease(ctx);
    // Screen captures are opaque; force alpha to 255 in RGBA order.
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    Frame::from_rgba(width_u32, height_u32, &rgba)
}

fn capture_with_screencapturekit(
    display: &DisplayGeometry,
    display_id: CgDirectDisplayId,
) -> Result<Frame, (bool, String)> {
    if SC_DISABLED.load(Ordering::Relaxed) {
        return Err((
            false,
            "ScreenCaptureKit disabled after a previous timeout".into(),
        ));
    }
    if !screencapturekit_loaded() {
        return Err((
            false,
            "ScreenCaptureKit framework could not be loaded (requires macOS 12.3+)".into(),
        ));
    }
    unsafe {
        let _pool = AutoreleasePool::push();
        let shot_cls = objc_getClass(c"SCScreenshotManager".as_ptr());
        if shot_cls.is_null()
            || !msg_bool_sel(
                shot_cls,
                c"respondsToSelector:",
                c"captureImageWithFilter:configuration:completionHandler:",
            )
        {
            return Err((
                false,
                "SCScreenshotManager unavailable (requires macOS 14+)".into(),
            ));
        }
        let content_cls = objc_getClass(c"SCShareableContent".as_ptr());
        if content_cls.is_null() {
            return Err((
                false,
                "SCShareableContent class unavailable (requires macOS 12.3+)".into(),
            ));
        }
        *SC_CONTENT_RESULT.lock().unwrap_or_else(|p| p.into_inner()) = None;
        msg_void_ptr(
            content_cls,
            c"getShareableContentWithCompletionHandler:",
            ptr::addr_of!(SC_CONTENT_BLOCK) as *mut c_void,
        );
        let content_ptr = match wait_completion(
            &SC_CONTENT_RESULT,
            &SC_CONTENT_CV,
            Duration::from_secs(5),
            "shareable content",
        ) {
            Ok(ptr) => ptr,
            Err((timed_out, msg)) => {
                if timed_out {
                    SC_DISABLED.store(true, Ordering::Relaxed);
                }
                return Err((timed_out, msg));
            }
        };
        let content = content_ptr as *mut c_void;
        let _content_guard = ObjGuard::new(content);

        let displays = msg0_obj(content, c"displays");
        if displays.is_null() {
            return Err((false, "ScreenCaptureKit returned no displays array".into()));
        }
        let count = msg0_usize(displays, c"count");
        let mut sc_display = ptr::null_mut();
        for index in 0..count {
            let candidate = msg_obj_at_index(displays, c"objectAtIndex:", index);
            if candidate.is_null() {
                continue;
            }
            if msg0_u32(candidate, c"displayID") == display_id {
                sc_display = candidate;
                break;
            }
        }
        if sc_display.is_null() {
            return Err((
                false,
                format!("ScreenCaptureKit did not list primary display {display_id}"),
            ));
        }

        let filter_cls = objc_getClass(c"SCContentFilter".as_ptr());
        let array_cls = objc_getClass(c"NSArray".as_ptr());
        if filter_cls.is_null() || array_cls.is_null() {
            return Err((false, "SCContentFilter/NSArray classes unavailable".into()));
        }
        let empty_windows = msg0_obj(array_cls, c"array");
        let filter_alloc = msg0_obj(filter_cls, c"alloc");
        let filter = msg2_obj(
            filter_alloc,
            c"initWithDisplay:excludingWindows:",
            sc_display,
            empty_windows,
        );
        if filter.is_null() {
            return Err((false, "SCContentFilter init failed".into()));
        }
        let _filter_guard = ObjGuard::new(filter);

        let cfg_cls = objc_getClass(c"SCStreamConfiguration".as_ptr());
        if cfg_cls.is_null() {
            return Err((false, "SCStreamConfiguration class unavailable".into()));
        }
        let cfg = msg0_obj(msg0_obj(cfg_cls, c"alloc"), c"init");
        if cfg.is_null() {
            return Err((false, "SCStreamConfiguration init failed".into()));
        }
        let _cfg_guard = ObjGuard::new(cfg);
        let width = display.physical_width().max(1) as usize;
        let height = display.physical_height().max(1) as usize;
        msg_void_usize(cfg, c"setWidth:", width);
        msg_void_usize(cfg, c"setHeight:", height);
        msg_void_bool(cfg, c"setShowsCursor:", false);
        msg_void_bool(cfg, c"setCapturesAudio:", false);
        msg_void_bool(cfg, c"setScalesToFit:", true);

        *SC_IMAGE_RESULT.lock().unwrap_or_else(|p| p.into_inner()) = None;
        msg_void_3ptr(
            shot_cls,
            c"captureImageWithFilter:configuration:completionHandler:",
            filter,
            cfg,
            ptr::addr_of!(SC_IMAGE_BLOCK) as *mut c_void,
        );
        let image_ptr = match wait_completion(
            &SC_IMAGE_RESULT,
            &SC_IMAGE_CV,
            Duration::from_secs(5),
            "screenshot",
        ) {
            Ok(ptr) => ptr,
            Err((timed_out, msg)) => {
                if timed_out {
                    SC_DISABLED.store(true, Ordering::Relaxed);
                }
                return Err((timed_out, msg));
            }
        };
        let image = image_ptr as CgImageRef;
        let _image_guard = ImageGuard::new(image);
        cgimage_to_frame(image).map_err(|e| (false, e.to_string()))
    }
}

fn capture_with_coregraphics(display_id: CgDirectDisplayId) -> Result<Frame, SkyError> {
    unsafe {
        let image = CGDisplayCreateImage(display_id);
        if image.is_null() {
            return Err(SkyError::Backend(format!(
                "CGDisplayCreateImage returned null for display {display_id} (Screen Recording permission or deprecated API unavailable)"
            )));
        }
        let _guard = ImageGuard::new(image);
        cgimage_to_frame(image)
    }
}

// ---------------------------------------------------------------------------
// AppKit / window info
// ---------------------------------------------------------------------------

unsafe fn frontmost_app() -> Option<(i32, String)> {
    if !appkit_loaded() {
        return None;
    }
    let _pool = AutoreleasePool::push();
    let cls = objc_getClass(c"NSWorkspace".as_ptr());
    if cls.is_null() {
        return None;
    }
    let workspace = msg0_obj(cls, c"sharedWorkspace");
    if workspace.is_null() {
        return None;
    }
    let app = msg0_obj(workspace, c"frontmostApplication");
    if app.is_null() {
        return None;
    }
    let pid = msg0_i32(app, c"processIdentifier");
    if pid <= 0 {
        return None;
    }
    let name_obj = msg0_obj(app, c"localizedName");
    let name = nsstring_to_rust(name_obj, 256).unwrap_or_default();
    Some((pid, name))
}

unsafe fn dict_get_i64(dict: CfDictionaryRef, key: CfTypeRef) -> Option<i64> {
    let value = CFDictionaryGetValue(dict, key);
    if value.is_null() {
        None
    } else {
        cf_i64(value)
    }
}

unsafe fn dict_get_string(dict: CfDictionaryRef, key: CfTypeRef, max: isize) -> Option<String> {
    let value = CFDictionaryGetValue(dict, key);
    if value.is_null() {
        None
    } else {
        cf_string_to_rust(value, max)
    }
}

struct CgWindowInfo {
    title: String,
    owner: String,
    bounds: Option<RectPx>,
}

unsafe fn cg_window_for_pid(pid: i32) -> Option<CgWindowInfo> {
    let array = CGWindowListCopyWindowInfo(
        CG_WINDOW_LIST_ON_SCREEN_ONLY | CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
        CG_NULL_WINDOW_ID,
    );
    let _array_guard = CfOwned::from_create(array)?;
    let pid_key = cf_string_new_cstr(c"kCGWindowOwnerPID")?;
    let layer_key = cf_string_new_cstr(c"kCGWindowLayer")?;
    let bounds_key = cf_string_new_cstr(c"kCGWindowBounds")?;
    let name_key = cf_string_new_cstr(c"kCGWindowName")?;
    let owner_key = cf_string_new_cstr(c"kCGWindowOwnerName")?;

    let count = CFArrayGetCount(array);
    let mut fallback: Option<CgWindowInfo> = None;
    for index in 0..count {
        let dict = CFArrayGetValueAtIndex(array, index);
        if dict.is_null() {
            continue;
        }
        let Some(owner_pid) = dict_get_i64(dict, pid_key.0) else {
            continue;
        };
        if owner_pid != pid as i64 {
            continue;
        }
        let bounds = {
            let value = CFDictionaryGetValue(dict, bounds_key.0);
            if value.is_null() {
                None
            } else {
                let mut rect = CgRect::default();
                if CGRectMakeWithDictionaryRepresentation(value, &mut rect) != 0
                    && rect.origin.x.is_finite()
                    && rect.origin.y.is_finite()
                    && rect.size.width.is_finite()
                    && rect.size.height.is_finite()
                    && rect.size.width >= 1.0
                    && rect.size.height >= 1.0
                {
                    Some(RectPx {
                        x: rect.origin.x.round() as i32,
                        y: rect.origin.y.round() as i32,
                        w: rect.size.width.round().max(1.0) as u32,
                        h: rect.size.height.round().max(1.0) as u32,
                    })
                } else {
                    None
                }
            }
        };
        let layer = dict_get_i64(dict, layer_key.0).unwrap_or(0);
        let title = dict_get_string(dict, name_key.0, 256).unwrap_or_default();
        let owner = dict_get_string(dict, owner_key.0, 256).unwrap_or_default();
        let candidate = CgWindowInfo {
            title,
            owner,
            bounds,
        };
        if layer == 0 && candidate.bounds.is_some() {
            return Some(candidate);
        }
        if fallback.is_none() && candidate.bounds.is_some() {
            fallback = Some(candidate);
        }
    }
    fallback
}

// ---------------------------------------------------------------------------
// AXUIElement control map
// ---------------------------------------------------------------------------

const AX_ATTR_COUNT: usize = 16;
const AX_FOCUSED_APPLICATION: usize = 0;
const AX_FOCUSED_WINDOW: usize = 1;
const AX_ROLE: usize = 2;
const AX_SUBROLE: usize = 3;
const AX_HIDDEN: usize = 4;
const AX_ENABLED: usize = 5;
const AX_MINIMIZED: usize = 6;
const AX_FRONTMOST: usize = 7;
const AX_POSITION: usize = 8;
const AX_SIZE: usize = 9;
const AX_TITLE: usize = 10;
const AX_DESCRIPTION: usize = 11;
const AX_CHILDREN: usize = 12;
const AX_VISIBLE_CHILDREN: usize = 13;
const AX_WINDOW: usize = 14;
const AX_PARENT: usize = 15;

const AX_MAX_NODES: usize = 400;
const AX_MAX_DEPTH: usize = 10;
const AX_MAX_CHILDREN: usize = 128;
const AX_TIME_BUDGET: Duration = Duration::from_millis(300);
const AX_CALL_TIMEOUT_SECS: f32 = 0.04;

struct AxKeys {
    names: [CfOwned; AX_ATTR_COUNT],
}

impl AxKeys {
    fn new() -> Result<Self, SkyError> {
        let names = [
            c"AXFocusedApplication",
            c"AXFocusedWindow",
            c"AXRole",
            c"AXSubrole",
            c"AXHidden",
            c"AXEnabled",
            c"AXMinimized",
            c"AXFrontmost",
            c"AXPosition",
            c"AXSize",
            c"AXTitle",
            c"AXDescription",
            c"AXChildren",
            c"AXVisibleChildren",
            c"AXWindow",
            c"AXParent",
        ];
        let mut owned: Vec<CfOwned> = Vec::with_capacity(AX_ATTR_COUNT);
        for name in names {
            let key = cf_string_new_cstr(name)
                .ok_or_else(|| SkyError::Backend("failed to create AX attribute string".into()))?;
            owned.push(key);
        }
        let names: [CfOwned; AX_ATTR_COUNT] = owned
            .try_into()
            .map_err(|_| SkyError::Backend("AX key table size mismatch".into()))?;
        Ok(Self { names })
    }

    fn get(&self, index: usize) -> CfStringRef {
        self.names[index].0
    }
}

fn map_ax_role(role: &str, subrole: &str) -> Option<ControlRole> {
    if subrole == "AXSwitch" {
        return Some(ControlRole::Switch);
    }
    if subrole == "AXTabButton" {
        return Some(ControlRole::Tab);
    }
    match role {
        "AXButton" => Some(ControlRole::Button),
        "AXLink" => Some(ControlRole::Link),
        "AXCheckBox" => Some(ControlRole::Checkbox),
        "AXTab" | "AXTabButton" => Some(ControlRole::Tab),
        "AXRadioButton" => Some(ControlRole::Radio),
        "AXMenuItem" => Some(ControlRole::MenuItem),
        "AXSwitch" => Some(ControlRole::Switch),
        "AXTextField" | "AXTextArea" => Some(ControlRole::TextField),
        _ => None,
    }
}

fn is_ax_container_role(role: &str) -> bool {
    matches!(
        role,
        "AXWindow"
            | "AXGroup"
            | "AXToolbar"
            | "AXWebArea"
            | "AXScrollArea"
            | "AXSplitGroup"
            | "AXTabGroup"
            | "AXRadioGroup"
            | "AXSheet"
            | "AXDrawer"
            | "AXPopover"
            | "AXList"
            | "AXTable"
            | "AXOutline"
            | "AXRow"
            | "AXCell"
            | "AXGrid"
            | "AXMenu"
    )
}

unsafe fn ax_attr(el: AxUiElementRef, key: CfStringRef) -> Option<CfOwned> {
    let mut value: CfTypeRef = ptr::null();
    if AXUIElementCopyAttributeValue(el, key, &mut value) == 0 && !value.is_null() {
        Some(CfOwned(value))
    } else {
        None
    }
}

unsafe fn ax_string(el: AxUiElementRef, key: CfStringRef, max_utf16: isize) -> Option<String> {
    let value = ax_attr(el, key)?;
    cf_string_to_rust(value.0, max_utf16)
}

unsafe fn ax_bool(el: AxUiElementRef, key: CfStringRef) -> Option<bool> {
    let value = ax_attr(el, key)?;
    cf_bool_value(value.0)
}

unsafe fn ax_pid(el: AxUiElementRef) -> Option<i32> {
    if el.is_null() || CFGetTypeID(el as CfTypeRef) != AXUIElementGetTypeID() {
        return None;
    }
    let mut pid: i32 = 0;
    if AXUIElementGetPid(el, &mut pid) == 0 && pid > 0 {
        Some(pid)
    } else {
        None
    }
}

unsafe fn ax_bounds(el: AxUiElementRef, keys: &AxKeys) -> Option<(f64, f64, f64, f64)> {
    let position = ax_attr(el, keys.get(AX_POSITION))?;
    let size = ax_attr(el, keys.get(AX_SIZE))?;
    if CFGetTypeID(position.0) != AXValueGetTypeID() || CFGetTypeID(size.0) != AXValueGetTypeID() {
        return None;
    }
    let mut point = CgPoint::default();
    let mut extent = CgSize::default();
    if AXValueGetValue(
        position.0,
        K_AX_VALUE_CG_POINT,
        (&mut point as *mut CgPoint).cast::<c_void>(),
    ) == 0
        || AXValueGetValue(
            size.0,
            K_AX_VALUE_CG_SIZE,
            (&mut extent as *mut CgSize).cast::<c_void>(),
        ) == 0
    {
        return None;
    }
    if !point.x.is_finite()
        || !point.y.is_finite()
        || !extent.width.is_finite()
        || !extent.height.is_finite()
        || extent.width <= 0.0
        || extent.height <= 0.0
    {
        return None;
    }
    Some((point.x, point.y, extent.width, extent.height))
}

unsafe fn ax_children(el: AxUiElementRef, key: CfStringRef) -> Vec<CfOwned> {
    let mut values: CfArrayRef = ptr::null();
    if AXUIElementCopyAttributeValues(el, key, 0, AX_MAX_CHILDREN as isize, &mut values) != 0
        || values.is_null()
    {
        return Vec::new();
    }
    let array_guard = CfOwned(values);
    if CFGetTypeID(values) != CFArrayGetTypeID() {
        return Vec::new();
    }
    let count = CFArrayGetCount(values).clamp(0, AX_MAX_CHILDREN as isize);
    let mut out = Vec::with_capacity(count as usize);
    for index in 0..count {
        let child = CFArrayGetValueAtIndex(values, index);
        if let Some(handle) = CfOwned::retain(child) {
            out.push(handle);
        }
    }
    drop(array_guard);
    out
}

unsafe fn ax_element_at_position(system: AxUiElementRef, x: f64, y: f64) -> Option<CfOwned> {
    let mut element: AxUiElementRef = ptr::null_mut();
    if AXUIElementCopyElementAtPosition(system, x as f32, y as f32, &mut element) == 0
        && !element.is_null()
    {
        Some(CfOwned(element as CfTypeRef))
    } else {
        None
    }
}

fn cf_equal(a: CfTypeRef, b: CfTypeRef) -> bool {
    if a.is_null() || b.is_null() {
        false
    } else {
        unsafe { CFEqual(a, b) != 0 }
    }
}

unsafe fn ax_hit_is_control(
    system: AxUiElementRef,
    owner: i32,
    el: AxUiElementRef,
    keys: &AxKeys,
    x: f64,
    y: f64,
) -> bool {
    let Some(top) = ax_element_at_position(system, x, y) else {
        return false;
    };
    if cf_equal(top.0, el as CfTypeRef) {
        return true;
    }
    let top_el = top.0 as AxUiElementRef;
    if ax_pid(top_el) != Some(owner) {
        return false;
    }
    AXUIElementSetMessagingTimeout(top_el, AX_CALL_TIMEOUT_SECS);
    let role = ax_string(top_el, keys.get(AX_ROLE), 64).unwrap_or_default();
    if role != "AXStaticText" && role != "AXImage" {
        return false;
    }
    match ax_attr(top_el, keys.get(AX_PARENT)) {
        Some(parent) => {
            ax_pid(parent.0 as AxUiElementRef) == Some(owner) && cf_equal(parent.0, el as CfTypeRef)
        }
        None => false,
    }
}

unsafe fn read_ax_control_map(
    display: &DisplayGeometry,
    active: Option<&WindowInfo>,
) -> Option<ControlMap> {
    if !accessibility_trusted() {
        return None;
    }
    let keys = AxKeys::new().ok()?;
    let system_owned = CfOwned::from_create(AXUIElementCreateSystemWide() as CfTypeRef)?;
    let system = system_owned.0 as AxUiElementRef;
    let app_owned = ax_attr(system, keys.get(AX_FOCUSED_APPLICATION))?;
    let app = app_owned.0 as AxUiElementRef;
    let owner = ax_pid(app)?;
    if owner <= 0 || owner == std::process::id() as i32 {
        return None;
    }
    AXUIElementSetMessagingTimeout(app, AX_CALL_TIMEOUT_SECS);
    if ax_bool(app, keys.get(AX_FRONTMOST)) == Some(false)
        || ax_bool(app, keys.get(AX_HIDDEN)) == Some(true)
    {
        return None;
    }
    let win_owned = ax_attr(app, keys.get(AX_FOCUSED_WINDOW))?;
    let win = win_owned.0 as AxUiElementRef;
    if ax_pid(win) != Some(owner) {
        return None;
    }
    AXUIElementSetMessagingTimeout(win, AX_CALL_TIMEOUT_SECS);
    if ax_string(win, keys.get(AX_ROLE), 64).as_deref() != Some("AXWindow") {
        return None;
    }
    if ax_bool(win, keys.get(AX_MINIMIZED)) == Some(true) {
        return None;
    }
    let (wx, wy, ww, wh) = ax_bounds(win, &keys)?;

    let app_name = active
        .map(|w| w.app.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| frontmost_app().map(|(_, name)| name))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let window_title = ax_string(win, keys.get(AX_TITLE), 256)
        .or_else(|| active.map(|w| w.title.trim().to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| app_name.clone());

    let deadline = Instant::now() + AX_TIME_BUDGET;
    let mut queue: VecDeque<(CfOwned, usize)> = VecDeque::new();
    if let Some(root) = CfOwned::retain(win as CfTypeRef) {
        queue.push_back((root, 0));
    }
    let mut controls: Vec<RawControl> = Vec::new();
    let mut visited = 0usize;
    let mut next_id = 0usize;
    while let Some((el_owned, depth)) = queue.pop_front() {
        if visited >= AX_MAX_NODES
            || controls.len() >= MAX_SNAPSHOT_CONTROLS
            || Instant::now() >= deadline
        {
            break;
        }
        visited += 1;
        let el = el_owned.0 as AxUiElementRef;
        if ax_pid(el) != Some(owner) {
            continue;
        }
        AXUIElementSetMessagingTimeout(el, AX_CALL_TIMEOUT_SECS);
        let role = ax_string(el, keys.get(AX_ROLE), 64).unwrap_or_default();
        let subrole = ax_string(el, keys.get(AX_SUBROLE), 64).unwrap_or_default();
        // Never read AXValue or descend into editable/secure fields.
        if role == "AXSecureTextField" || subrole == "AXSecureTextField" {
            continue;
        }
        // Text fields/areas are included as label/center controls only (their
        // AXValue is never read below); secure fields stay excluded.
        if ax_bool(el, keys.get(AX_HIDDEN)) == Some(true) {
            continue;
        }
        if is_ax_container_role(&role) {
            if depth < AX_MAX_DEPTH && ax_bool(el, keys.get(AX_ENABLED)) != Some(false) {
                let mut children = ax_children(el, keys.get(AX_VISIBLE_CHILDREN));
                if children.is_empty() {
                    children = ax_children(el, keys.get(AX_CHILDREN));
                }
                for child in children.into_iter().take(AX_MAX_CHILDREN) {
                    queue.push_back((child, depth + 1));
                }
            }
            continue;
        }
        let Some(control_role) = map_ax_role(&role, &subrole) else {
            continue;
        };
        if ax_bool(el, keys.get(AX_ENABLED)) != Some(true) {
            continue;
        }
        let Some(parent) = ax_attr(el, keys.get(AX_WINDOW)) else {
            continue;
        };
        if !cf_equal(parent.0, win as CfTypeRef) {
            continue;
        }
        let Some((x, y, w, h)) = ax_bounds(el, &keys) else {
            continue;
        };
        if x < wx || y < wy || x + w > wx + ww || y + h > wy + wh {
            continue;
        }
        let title = ax_string(el, keys.get(AX_TITLE), 96);
        let description = ax_string(el, keys.get(AX_DESCRIPTION), 96);
        let label = title.or(description).unwrap_or_default();
        let cleaned = clean_name(&label);
        if cleaned.is_empty() {
            continue;
        }
        // System-wide hit testing respects z-order; drop controls covered by
        // another app/overlay or an unrelated sibling.
        if !ax_hit_is_control(system, owner, el, &keys, x + w / 2.0, y + h / 2.0) {
            continue;
        }
        controls.push(RawControl {
            id: format!("ax-{next_id}"),
            role: control_role,
            name: cleaned,
            x,
            y,
            width: w,
            height: h,
        });
        next_id += 1;
    }

    // The focused window must not have changed while the tree was read.
    let latest_win = ax_attr(system, keys.get(AX_FOCUSED_APPLICATION))
        .and_then(|app2| ax_attr(app2.0 as AxUiElementRef, keys.get(AX_FOCUSED_WINDOW)));
    let still_same_window = latest_win
        .as_ref()
        .is_some_and(|latest| cf_equal(latest.0, win as CfTypeRef));
    if !still_same_window {
        return None;
    }
    let snapshot = ControlSnapshot {
        app: app_name,
        window: window_title,
        controls,
    };
    if snapshot.window.trim().is_empty() {
        return None;
    }
    Some(ControlMap::from_snapshot(&snapshot, display))
}

// ---------------------------------------------------------------------------
// Input helpers (CGEvent)
// ---------------------------------------------------------------------------

fn post_event(event: *mut c_void, what: &str) -> Result<(), SkyError> {
    if event.is_null() {
        return Err(SkyError::Backend(format!(
            "macOS failed to create CGEvent for {what}"
        )));
    }
    unsafe {
        CGEventPost(KCG_HID_EVENT_TAP, event);
        CFRelease(event);
    }
    Ok(())
}

fn post_key(code: u16, down: bool, flags: u64, what: &str) -> Result<(), SkyError> {
    let event = unsafe { CGEventCreateKeyboardEvent(ptr::null_mut(), code, down) };
    if event.is_null() {
        return Err(SkyError::Backend(format!(
            "macOS failed to create keyboard event for {what}"
        )));
    }
    unsafe {
        CGEventSetFlags(event, flags);
        CGEventPost(KCG_HID_EVENT_TAP, event);
        CFRelease(event);
    }
    Ok(())
}

fn send_chord(chord: &str) -> Result<(), SkyError> {
    ensure_accessibility()?;
    let chord = parse_chord(chord)?;
    let mut flags = 0u64;
    let mut held: Vec<(u16, u64)> = Vec::with_capacity(chord.modifiers.len());
    for modifier in &chord.modifiers {
        let flag = modifier.event_flag();
        flags |= flag;
        post_key(modifier.key_code(), true, flags, "modifier")?;
        held.push((modifier.key_code(), flag));
    }
    post_key(chord.key_code, true, flags, "chord key")?;
    post_key(chord.key_code, false, flags, "chord key")?;
    for (code, flag) in held.into_iter().rev() {
        flags &= !flag;
        post_key(code, false, flags, "modifier")?;
    }
    Ok(())
}

const MAX_UNICODE_CHUNK_UNITS: usize = 12;

/// Split text into UTF-16 chunks that never split a surrogate pair and keep
/// each event within the small per-event Unicode string size used by
/// CGEventKeyboardSetUnicodeString.
fn unicode_chunks(text: &str) -> Vec<Vec<u16>> {
    let mut chunks = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    for ch in text.chars() {
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        if !current.is_empty() && current.len() + encoded.len() > MAX_UNICODE_CHUNK_UNITS {
            chunks.push(mem::take(&mut current));
        }
        current.extend_from_slice(encoded);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn type_unicode(text: &str) -> Result<(), SkyError> {
    if text.is_empty() {
        return Ok(());
    }
    ensure_accessibility()?;
    for chunk in unicode_chunks(text) {
        for down in [true, false] {
            let event = unsafe { CGEventCreateKeyboardEvent(ptr::null_mut(), 0, down) };
            if event.is_null() {
                return Err(SkyError::Backend(
                    "macOS failed to create keyboard event for Unicode typing".into(),
                ));
            }
            unsafe {
                CGEventSetFlags(event, 0);
                CGEventKeyboardSetUnicodeString(event, chunk.len(), chunk.as_ptr());
                CGEventPost(KCG_HID_EVENT_TAP, event);
                CFRelease(event);
            }
        }
    }
    Ok(())
}

fn current_pointer_os() -> Result<CgPoint, SkyError> {
    unsafe {
        let event = CGEventCreate(ptr::null_mut());
        if event.is_null() {
            return Err(SkyError::Backend(
                "macOS CGEventCreate failed for pointer position".into(),
            ));
        }
        let point = CGEventGetLocation(event);
        CFRelease(event);
        if !point.x.is_finite() || !point.y.is_finite() {
            return Err(SkyError::Backend(
                "macOS returned a non-finite pointer position".into(),
            ));
        }
        Ok(point)
    }
}

fn move_pointer_os(point: CgPoint) -> Result<(), SkyError> {
    ensure_accessibility()?;
    unsafe {
        let err = CGWarpMouseCursorPosition(point);
        if err != 0 {
            return Err(SkyError::Backend(format!(
                "CGWarpMouseCursorPosition failed with CGError {err}"
            )));
        }
    }
    let event = unsafe {
        CGEventCreateMouseEvent(
            ptr::null_mut(),
            CG_EVENT_MOUSE_MOVED,
            point,
            CG_MOUSE_BUTTON_LEFT,
        )
    };
    post_event(event, "pointer move")
}

// ---------------------------------------------------------------------------
// App launch (closed allowlist -> /usr/bin/open)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum OpenTarget {
    App(&'static str),
    Path(String),
}

fn open_targets(canonical: &str, home: &str) -> Option<Vec<OpenTarget>> {
    let folder = |name: &str| Some(vec![OpenTarget::Path(format!("{home}/{name}"))]);
    let apps = |names: &[&'static str]| {
        Some(
            names
                .iter()
                .map(|name| OpenTarget::App(name))
                .collect::<Vec<_>>(),
        )
    };
    match canonical {
        "desktop" => folder("Desktop"),
        "downloads" => folder("Downloads"),
        "documents" => folder("Documents"),
        "pictures" => folder("Pictures"),
        "videos" => folder("Movies"),
        "calculator" => apps(&["Calculator"]),
        "notes" => apps(&["Notes"]),
        "textedit" | "notepad" => apps(&["TextEdit"]),
        "files" => apps(&["Finder"]),
        "browser" => apps(&["Safari"]),
        "chrome" => apps(&["Google Chrome", "Chromium"]),
        "settings" => apps(&["System Settings", "System Preferences"]),
        "calendar" => apps(&["Calendar"]),
        "mail" => apps(&["Mail"]),
        "music" => apps(&["Music"]),
        "camera" => apps(&["Photo Booth"]),
        "spotify" => apps(&["Spotify"]),
        "slack" => apps(&["Slack"]),
        _ => None,
    }
}

fn launch_mac_app(canonical: &str) -> Result<(), SkyError> {
    let home = std::env::var("HOME")
        .map_err(|_| SkyError::Backend("HOME is not set; cannot resolve folder".into()))?;
    let targets = open_targets(canonical, &home)
        .ok_or_else(|| SkyError::Backend(format!("unsupported app: {canonical}")))?;
    let mut errors = Vec::new();
    for target in targets {
        let output = match &target {
            OpenTarget::App(name) => std::process::Command::new("/usr/bin/open")
                .args(["-a", name])
                .output(),
            OpenTarget::Path(path) => std::process::Command::new("/usr/bin/open")
                .arg(path)
                .output(),
        };
        match output {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                errors.push(format!(
                    "{target:?}: {}",
                    if stderr.is_empty() {
                        "open failed".to_string()
                    } else {
                        stderr
                    }
                ));
            }
            Err(err) => {
                return Err(SkyError::Backend(format!(
                    "failed to run /usr/bin/open for {canonical}: {err}"
                )));
            }
        }
    }
    Err(SkyError::Backend(format!(
        "no macOS launcher succeeded for {canonical}: {}",
        errors.join("; ")
    )))
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

pub struct MacDriver;

impl MacDriver {
    pub fn detect() -> Result<Self, SkyError> {
        let _ = primary_display()?;
        Ok(Self)
    }
}

impl PlatformDriver for MacDriver {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn display_info(&self) -> Result<DisplayGeometry, SkyError> {
        Ok(primary_display()?.geometry)
    }

    fn capture_screen(&self) -> Result<Frame, SkyError> {
        if !screen_capture_granted() {
            return Err(SkyError::Permission(
                "macOS Screen Recording permission is required (System Settings > Privacy & Security > Screen Recording)"
                    .into(),
            ));
        }
        let _serial = CAPTURE_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let primary = primary_display()?;
        let sc_error = match capture_with_screencapturekit(&primary.geometry, primary.id) {
            Ok(frame) => return Ok(frame),
            Err((_, err)) => err,
        };
        match capture_with_coregraphics(primary.id) {
            Ok(frame) => Ok(frame),
            Err(cg_err) => Err(SkyError::Backend(format!(
                "macOS capture failed: ScreenCaptureKit: {sc_error}; CoreGraphics fallback: {cg_err}"
            ))),
        }
    }

    fn pointer_position(&self) -> Result<(f32, f32), SkyError> {
        let geometry = self.display_info()?;
        let point = current_pointer_os()?;
        Ok(geometry.os_to_norm(point.x, point.y, false))
    }

    fn move_pointer(&self, nx: f32, ny: f32) -> Result<(), SkyError> {
        validate_norm(nx, ny)?;
        let geometry = self.display_info()?;
        let point = quartz_point(&geometry, nx, ny);
        move_pointer_os(point)
    }

    fn click(&self, kind: ClickKind, at: Option<(f32, f32)>) -> Result<(), SkyError> {
        ensure_accessibility()?;
        let point = match at {
            Some((nx, ny)) => {
                validate_norm(nx, ny)?;
                let geometry = self.display_info()?;
                let point = quartz_point(&geometry, nx, ny);
                move_pointer_os(point)?;
                point
            }
            None => current_pointer_os()?,
        };
        let (down_type, up_type, button, count) = match kind {
            ClickKind::Left => (
                CG_EVENT_LEFT_MOUSE_DOWN,
                CG_EVENT_LEFT_MOUSE_UP,
                CG_MOUSE_BUTTON_LEFT,
                1,
            ),
            ClickKind::Double => (
                CG_EVENT_LEFT_MOUSE_DOWN,
                CG_EVENT_LEFT_MOUSE_UP,
                CG_MOUSE_BUTTON_LEFT,
                2,
            ),
            ClickKind::Right => (
                CG_EVENT_RIGHT_MOUSE_DOWN,
                CG_EVENT_RIGHT_MOUSE_UP,
                CG_MOUSE_BUTTON_RIGHT,
                1,
            ),
        };
        for click_count in 1..=count {
            unsafe {
                let down = CGEventCreateMouseEvent(ptr::null_mut(), down_type, point, button);
                if down.is_null() {
                    return Err(SkyError::Backend(
                        "macOS failed to create mouse down event".into(),
                    ));
                }
                CGEventSetIntegerValueField(down, CG_MOUSE_EVENT_CLICK_STATE, click_count);
                post_event(down, "mouse down")?;
                let up = CGEventCreateMouseEvent(ptr::null_mut(), up_type, point, button);
                if up.is_null() {
                    return Err(SkyError::Backend(
                        "macOS failed to create mouse up event".into(),
                    ));
                }
                CGEventSetIntegerValueField(up, CG_MOUSE_EVENT_CLICK_STATE, click_count);
                post_event(up, "mouse up")?;
            }
            if count == 2 && click_count == 1 {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        Ok(())
    }

    fn scroll(&self, dy: i64) -> Result<(), SkyError> {
        let notches = scroll_notches(dy);
        if notches == 0 {
            return Ok(());
        }
        ensure_accessibility()?;
        // Host line units: positive wheel1 scrolls up, so invert dy where
        // positive dy means scroll down.
        let wheel1: c_int = -notches;
        let event = unsafe {
            CGEventCreateScrollWheelEvent(ptr::null_mut(), CG_SCROLL_EVENT_UNIT_LINE, 1, wheel1)
        };
        post_event(event, "scroll")
    }

    fn press(&self, chord: &str) -> Result<(), SkyError> {
        send_chord(chord)
    }

    fn type_text(&self, text: &str) -> Result<(), SkyError> {
        type_unicode(text)
    }

    fn open_app(&self, app: &str) -> Result<(), SkyError> {
        let canonical = canonical_app(app)
            .ok_or_else(|| SkyError::Backend(format!("unsupported app: {app}")))?;
        launch_mac_app(canonical)
    }

    fn active_window(&self) -> Result<Option<WindowInfo>, SkyError> {
        let Some((pid, ws_name)) = (unsafe { frontmost_app() }) else {
            return Ok(None);
        };
        let cg_info = unsafe { cg_window_for_pid(pid) };
        let (app, title, bounds) = match cg_info {
            Some(info) => {
                let app = if ws_name.trim().is_empty() {
                    if info.owner.trim().is_empty() {
                        "unknown".to_string()
                    } else {
                        info.owner
                    }
                } else {
                    ws_name
                };
                let title = if info.title.trim().is_empty() {
                    app.clone()
                } else {
                    info.title
                };
                (app, title, info.bounds)
            }
            None => {
                let app = if ws_name.trim().is_empty() {
                    "unknown".to_string()
                } else {
                    ws_name
                };
                let title = app.clone();
                (app, title, None)
            }
        };
        Ok(Some(WindowInfo { app, title, bounds }))
    }

    fn control_map(&self) -> Result<Option<ControlMap>, SkyError> {
        let display = match self.display_info() {
            Ok(display) => display,
            Err(_) => return Ok(None),
        };
        let active = self.active_window().ok().flatten();
        Ok(unsafe { read_ax_control_map(&display, active.as_ref()) })
    }

    fn permissions(&self) -> Permissions {
        // Preflight APIs are non-prompting and only expose a boolean, so they
        // cannot distinguish "not yet requested" from "denied"; report
        // Granted when usable and Denied otherwise. Microphone uses
        // AVAuthorizationStatus which distinguishes NotDetermined -> Unknown.
        let screen = if screen_capture_granted() {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        };
        let trusted = accessibility_trusted();
        let access = if trusted {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        };
        Permissions {
            screen_capture: screen,
            input_control: access,
            microphone: microphone_permission(),
            accessibility: access,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chord_mapping_and_validation() {
        let chord = parse_chord("  PRIMARY + Shift + Tab ").unwrap();
        assert_eq!(
            chord.modifiers,
            vec![MacModifier::Command, MacModifier::Shift]
        );
        assert_eq!(chord.key_code, 48);

        let chord = parse_chord("ctrl+c").unwrap();
        assert_eq!(chord.modifiers, vec![MacModifier::Control]);
        assert_eq!(chord.key_code, 8);

        let chord = parse_chord("Meta+Alt+Ctrl+Shift+F4").unwrap();
        assert_eq!(
            chord.modifiers,
            vec![
                MacModifier::Command,
                MacModifier::Alternate,
                MacModifier::Control,
                MacModifier::Shift
            ]
        );
        assert_eq!(chord.key_code, 118);

        assert!(parse_chord("ctrl+=").is_ok());
        assert!(parse_chord("ctrl+-").is_ok());
        assert!(parse_chord("ctrl+[").is_ok());
        assert!(parse_chord("pagedown").is_ok());
        assert!(parse_chord("f12").is_ok());

        for bad in [
            "",
            "   ",
            "ctrl+",
            "+a",
            "ctrl++a",
            "hyper+a",
            "ctrl+ctrl+a",
            "ctrl+shift+alt+meta+primary+a",
            "ctrl+nope",
            "ctrl+é",
            "ctrl+F13",
            "ctrl+ab",
        ] {
            assert!(parse_chord(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn key_codes_cover_closed_grammar() {
        for key in [
            "space",
            "enter",
            "tab",
            "escape",
            "backspace",
            "delete",
            "home",
            "end",
            "left",
            "right",
            "up",
            "down",
            "pageup",
            "pagedown",
            "a",
            "z",
            "0",
            "9",
            ",",
            ".",
            "/",
            "=",
            "[",
            "]",
            "-",
            "f1",
            "f12",
        ] {
            assert!(mac_key_code(key).is_some(), "missing key code for {key}");
        }
        assert!(mac_key_code("f13").is_none());
        assert!(mac_key_code(";").is_none());
    }

    #[test]
    fn unicode_chunks_preserve_surrogate_pairs_and_persian() {
        let fa = unicode_chunks("سلام دنیا");
        assert_eq!(fa.len(), 1);
        assert_eq!(fa[0], "سلام دنیا".encode_utf16().collect::<Vec<_>>());

        // A surrogate pair (emoji) must stay in one chunk even at the boundary.
        let text = format!("{}{}", "a".repeat(11), "😀");
        let chunks = unicode_chunks(&text);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 11);
        assert_eq!(chunks[1], "😀".encode_utf16().collect::<Vec<_>>());
        for chunk in &chunks {
            assert!(chunk.len() <= MAX_UNICODE_CHUNK_UNITS);
            assert!(!chunk.is_empty());
        }
        // Every scalar round-trips and no chunk starts with a low surrogate.
        for chunk in &chunks {
            assert!(chunk[0] < 0xDC00 || chunk[0] > 0xDFFF);
        }
    }

    #[test]
    fn scroll_conversion_matches_notches() {
        assert_eq!(scroll_notches(0), 0);
        assert_eq!(scroll_notches(1), 1);
        assert_eq!(scroll_notches(120), 1);
        assert_eq!(scroll_notches(240), 2);
        assert_eq!(scroll_notches(-500), -5);
        assert_eq!(scroll_notches(9000), 25);
        assert_eq!(scroll_notches(-9000), -25);
    }

    #[test]
    fn quartz_mapping_is_top_left_and_inverse() {
        // Quartz/CGEvent global display coordinates have a top-left origin
        // (y down); using `norm_to_os(..., true)` would mirror y.
        let display = DisplayGeometry::new(0, 0, 1440, 900, 2.0);
        let top_left_ish = quartz_point(&display, 250.0, 100.0);
        assert_eq!(top_left_ish.x, 360.0);
        assert_eq!(top_left_ish.y, 90.0);
        let (nx, ny) = display.os_to_norm(top_left_ish.x, top_left_ish.y, false);
        assert!((nx - 250.0).abs() < 0.01);
        assert!((ny - 100.0).abs() < 0.01);
        // The bottom-left option is the opposite direction (AppKit).
        let (_, appkit_y) = display.norm_to_os(250.0, 100.0, true);
        assert_eq!(appkit_y, 810.0);
        assert_ne!(appkit_y, top_left_ish.y);
    }

    #[test]
    fn ax_role_mapping_and_containers() {
        assert_eq!(map_ax_role("AXButton", ""), Some(ControlRole::Button));
        assert_eq!(map_ax_role("AXLink", ""), Some(ControlRole::Link));
        assert_eq!(map_ax_role("AXCheckBox", ""), Some(ControlRole::Checkbox));
        assert_eq!(
            map_ax_role("AXCheckBox", "AXSwitch"),
            Some(ControlRole::Switch)
        );
        assert_eq!(map_ax_role("AXTab", ""), Some(ControlRole::Tab));
        assert_eq!(map_ax_role("AXTabGroup", ""), None);
        assert_eq!(map_ax_role("AXTab", "AXTabButton"), Some(ControlRole::Tab));
        assert_eq!(map_ax_role("AXRadioButton", ""), Some(ControlRole::Radio));
        assert_eq!(map_ax_role("AXMenuItem", ""), Some(ControlRole::MenuItem));
        assert_eq!(map_ax_role("AXStaticText", ""), None);
        assert_eq!(map_ax_role("AXTextField", ""), Some(ControlRole::TextField));
        assert!(is_ax_container_role("AXGroup"));
        assert!(is_ax_container_role("AXWebArea"));
        assert!(is_ax_container_role("AXWindow"));
        assert!(!is_ax_container_role("AXButton"));
        assert!(!is_ax_container_role("AXTextField"));
    }

    #[test]
    fn open_targets_are_closed_allowlist() {
        let targets = open_targets("videos", "/Users/me").unwrap();
        assert_eq!(targets, vec![OpenTarget::Path("/Users/me/Movies".into())]);
        let settings = open_targets("settings", "/Users/me").unwrap();
        assert_eq!(
            settings,
            vec![
                OpenTarget::App("System Settings"),
                OpenTarget::App("System Preferences")
            ]
        );
        let chrome = open_targets("chrome", "/Users/me").unwrap();
        assert_eq!(chrome[0], OpenTarget::App("Google Chrome"));
        assert!(open_targets("unknown", "/Users/me").is_none());
        // Canonical allowlist mapping keeps aliases closed.
        assert_eq!(canonical_app("Safari.app"), Some("browser"));
        assert_eq!(canonical_app("bash -c id"), None);
    }
}
