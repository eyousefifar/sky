//! AT-SPI control-map tree reader over D-Bus (Linux).
//!
//! The accessibility bus is discovered via `org.a11y.Bus.GetAddress` on the
//! session bus, then walked with bounded breadth-first D-Bus calls. Only
//! allowlisted control roles with finite, on-screen bounds become `RawControl`
//! entries; all names pass through `ControlMap::from_snapshot`'s redaction and
//! caps. Every failure/timeout returns `None` so callers keep the
//! screenshot-only path instead of failing a turn.
//!
//! Limitations: extents are screen/compositor coordinates compared against
//! the driver's primary `DisplayGeometry`; toolkits that expose no accessibility
//! tree unless a screen reader is enabled (e.g. Chromium without
//! `--force-renderer-accessibility`) yield a focused window with an empty
//! control list; Wayland-native GTK reports window-local extents (frame at
//! `0,0`) while X11/XWayland GTK reports screen-global extents, so Wayland
//! native GTK bounds are not globally placeable yet; non-control roles/text
//! contents are never collected; walking is synchronous/sequential per node
//! under [`ATSPI_TIME_BUDGET`].

use crate::controls::{
    ControlMap, ControlRole, ControlSnapshot, RawControl, MAX_SNAPSHOT_CONTROLS,
};
use crate::geometry::DisplayGeometry;
use crate::traits::{RectPx, WindowInfo};
use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::time::Duration;
use tokio::time::timeout;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

/// Hard caps so a pathological/hung accessibility tree cannot stall a turn.
pub const MAX_ATSPI_APPS: usize = 64;
pub const MAX_ATSPI_NODES: usize = 400;
pub const MAX_ATSPI_DEPTH: usize = 10;
pub const MAX_ATSPI_CHILDREN: usize = 128;
pub const ATSPI_TIME_BUDGET: Duration = Duration::from_millis(300);
pub const ATSPI_CALL_TIMEOUT: Duration = Duration::from_millis(60);

const ACCESSIBLE_IFACE: &str = "org.a11y.atspi.Accessible";
const COMPONENT_IFACE: &str = "org.a11y.atspi.Component";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";
const A11Y_REGISTRY: &str = "org.a11y.atspi.Registry";
const A11Y_ROOT: &str = "/org/a11y/atspi/accessible/root";
const A11Y_NULL: &str = "/org/a11y/atspi/null";

// AT-SPI state bit positions (from atspi-constants.h `AtspiStateType`).
const STATE_ACTIVE: usize = 1;
const STATE_FOCUSED: usize = 12;

/// Pure AT-SPI role name → control-map allowlist mapping. Unknown roles are
/// ignored.
pub fn atspi_role_to_control_role(role: &str) -> Option<ControlRole> {
    match role.trim().to_ascii_lowercase().as_str() {
        "push button" | "button" => Some(ControlRole::Button),
        "link" => Some(ControlRole::Link),
        "page tab" | "tab" => Some(ControlRole::Tab),
        "radio button" | "radio" => Some(ControlRole::Radio),
        "check box" | "checkbox" => Some(ControlRole::Checkbox),
        "menu item" | "menuitem" => Some(ControlRole::MenuItem),
        "switch" | "toggle button" => Some(ControlRole::Switch),
        "text" | "entry" | "text field" | "textfield" => Some(ControlRole::TextField),
        _ => None,
    }
}

/// Numeric AT-SPI role fallback (older bridges where `GetRoleName` is absent).
pub fn atspi_role_id_to_control_role(role: u32) -> Option<ControlRole> {
    match role {
        7 => Some(ControlRole::Checkbox),   // CHECK_BOX
        35 => Some(ControlRole::MenuItem),  // MENU_ITEM
        37 => Some(ControlRole::Tab),       // PAGE_TAB
        43 => Some(ControlRole::Button),    // PUSH_BUTTON
        44 => Some(ControlRole::Radio),     // RADIO_BUTTON
        61 => Some(ControlRole::Switch),    // TOGGLE_BUTTON
        79 => Some(ControlRole::TextField), // ENTRY
        86 => Some(ControlRole::Link),      // LINK
        _ => None,
    }
}

/// Whether an AT-SPI state bit array (little-endian u32 words) has `bit` set.
pub fn state_has_bit(words: &[u32], bit: usize) -> bool {
    words
        .get(bit / 32)
        .is_some_and(|word| (word >> (bit % 32)) & 1 == 1)
}

/// A node is considered focused/active when either ACTIVE or FOCUSED is set.
pub fn state_active_or_focused(words: &[u32]) -> bool {
    state_has_bit(words, STATE_ACTIVE) || state_has_bit(words, STATE_FOCUSED)
}

/// Filter out placeholder/null AT-SPI object references.
pub fn is_valid_child(dest: &str, path: &str) -> bool {
    !dest.trim().is_empty() && path.starts_with('/') && path != A11Y_NULL
}

/// A raw allowlisted accessibility node (screen pixel bounds).
#[derive(Debug, Clone, PartialEq)]
pub struct AtspiNode {
    pub id: String,
    pub role: ControlRole,
    pub name: String,
    pub bounds: Option<RectPx>,
}

/// Build a bounded raw snapshot from already-fetched nodes. Kept pure for
/// tests: role filtering, bounds validity, and the control cap happen here;
/// name redaction still happens in `ControlMap::from_snapshot`.
pub fn snapshot_from_atspi_nodes(app: &str, window: &str, nodes: &[AtspiNode]) -> ControlSnapshot {
    let mut controls = Vec::new();
    for node in nodes {
        let Some(rect) = node.bounds else {
            continue;
        };
        if rect.w < 3 || rect.h < 3 || node.id.is_empty() || node.name.trim().is_empty() {
            continue;
        }
        controls.push(RawControl {
            id: node.id.clone(),
            role: node.role,
            name: node.name.clone(),
            x: rect.x as f64,
            y: rect.y as f64,
            width: rect.w as f64,
            height: rect.h as f64,
        });
        if controls.len() >= MAX_SNAPSHOT_CONTROLS {
            break;
        }
    }
    ControlSnapshot {
        app: app.to_string(),
        window: window.to_string(),
        controls,
    }
}

/// Convert fetched nodes into the public redacted/normalized control map.
pub fn control_map_from_nodes(
    app: &str,
    window: &str,
    nodes: &[AtspiNode],
    display: &DisplayGeometry,
) -> Option<ControlMap> {
    if window.trim().is_empty() {
        return None;
    }
    Some(ControlMap::from_snapshot(
        &snapshot_from_atspi_nodes(app, window, nodes),
        display,
    ))
}

fn value_to_string(value: OwnedValue) -> Option<String> {
    match Value::from(value) {
        Value::Str(s) => Some(s.to_string()),
        Value::ObjectPath(p) => Some(p.as_str().to_string()),
        Value::Value(inner) => value_to_string((*inner).try_into_owned().ok()?),
        _ => None,
    }
}

async fn call_method(
    conn: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
) -> Option<zbus::Message> {
    timeout(
        ATSPI_CALL_TIMEOUT,
        conn.call_method(Some(dest), path, Some(iface), method, &()),
    )
    .await
    .ok()?
    .ok()
}

async fn call_method_with<B>(
    conn: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
    body: &B,
) -> Option<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    timeout(
        ATSPI_CALL_TIMEOUT,
        conn.call_method(Some(dest), path, Some(iface), method, body),
    )
    .await
    .ok()?
    .ok()
}

async fn fetch_name(conn: &Connection, dest: &str, path: &str) -> Option<String> {
    let msg = call_method_with(
        conn,
        dest,
        path,
        PROPERTIES_IFACE,
        "Get",
        &(ACCESSIBLE_IFACE, "Name"),
    )
    .await?;
    let value: OwnedValue = msg.body().deserialize().ok()?;
    value_to_string(value).filter(|s| !s.trim().is_empty())
}

async fn fetch_state(conn: &Connection, dest: &str, path: &str) -> Option<Vec<u32>> {
    let msg = call_method(conn, dest, path, ACCESSIBLE_IFACE, "GetState").await?;
    msg.body().deserialize::<Vec<u32>>().ok()
}

async fn fetch_role(conn: &Connection, dest: &str, path: &str) -> Option<ControlRole> {
    if let Some(msg) = call_method(conn, dest, path, ACCESSIBLE_IFACE, "GetRoleName").await {
        if let Ok(role) = msg.body().deserialize::<String>() {
            return atspi_role_to_control_role(&role);
        }
    }
    let msg = call_method(conn, dest, path, ACCESSIBLE_IFACE, "GetRole").await?;
    let id = msg.body().deserialize::<u32>().ok()?;
    atspi_role_id_to_control_role(id)
}

async fn fetch_children(conn: &Connection, dest: &str, path: &str) -> Vec<(String, String)> {
    let Some(msg) = call_method(conn, dest, path, ACCESSIBLE_IFACE, "GetChildren").await else {
        return Vec::new();
    };
    let Ok(children) = msg.body().deserialize::<Vec<(String, OwnedObjectPath)>>() else {
        return Vec::new();
    };
    children
        .into_iter()
        .filter_map(|(child_dest, child_path)| {
            let child_path = child_path.as_str().to_string();
            is_valid_child(&child_dest, &child_path).then_some((child_dest, child_path))
        })
        .take(MAX_ATSPI_CHILDREN)
        .collect()
}

async fn fetch_extents(conn: &Connection, dest: &str, path: &str) -> Option<RectPx> {
    // coord_type 0 = ATSPI_COORD_TYPE_SCREEN (compositor/desktop pixels).
    let msg = call_method_with(conn, dest, path, COMPONENT_IFACE, "GetExtents", &0u32).await?;
    let (x, y, w, h) = msg.body().deserialize::<(i32, i32, i32, i32)>().ok()?;
    if w < 3 || h < 3 {
        return None;
    }
    Some(RectPx {
        x,
        y,
        w: w as u32,
        h: h as u32,
    })
}

async fn accessibility_connection(session: &Connection) -> Option<Connection> {
    let msg = timeout(
        ATSPI_CALL_TIMEOUT,
        session.call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.a11y.Bus"),
            "GetAddress",
            &(),
        ),
    )
    .await
    .ok()?
    .ok()?;
    let address: String = msg.body().deserialize().ok()?;
    if address.trim().is_empty() {
        return None;
    }
    zbus::connection::Builder::address(address.as_str())
        .ok()?
        .build()
        .await
        .ok()
}

async fn registry_apps(a11y: &Connection) -> Vec<(String, String)> {
    fetch_children(a11y, A11Y_REGISTRY, A11Y_ROOT)
        .await
        .into_iter()
        .take(MAX_ATSPI_APPS)
        .collect()
}

fn name_matches(candidate: &str, wanted: &str) -> bool {
    let candidate = candidate.trim().to_ascii_lowercase();
    let wanted = wanted.trim().to_ascii_lowercase();
    if candidate.is_empty() || wanted.is_empty() {
        return false;
    }
    candidate == wanted || candidate.contains(&wanted) || wanted.contains(&candidate)
}

#[derive(Debug, Clone)]
struct ActiveContext {
    app: String,
    window: String,
    node: (String, String),
}

async fn find_active_context(
    a11y: &Connection,
    active: Option<&WindowInfo>,
) -> Option<ActiveContext> {
    let mut fallback: Option<ActiveContext> = None;
    for (app_dest, app_path) in registry_apps(a11y).await {
        let app_name = fetch_name(a11y, &app_dest, &app_path)
            .await
            .unwrap_or_default();
        let root_state = fetch_state(a11y, &app_dest, &app_path)
            .await
            .unwrap_or_default();
        let root_focused = state_active_or_focused(&root_state);
        let app_matches = active
            .is_some_and(|w| name_matches(&app_name, &w.app) || name_matches(&app_name, &w.title));
        let children = fetch_children(a11y, &app_dest, &app_path).await;

        let mut app_child_fallback: Option<ActiveContext> = None;
        for (child_dest, child_path) in children {
            let child_name = fetch_name(a11y, &child_dest, &child_path)
                .await
                .unwrap_or_default();
            let child_state = fetch_state(a11y, &child_dest, &child_path)
                .await
                .unwrap_or_default();
            let child_focused = state_active_or_focused(&child_state);
            let title_matches = active.is_some_and(|w| name_matches(&child_name, &w.title));
            let window_name = if child_name.trim().is_empty() {
                app_name.clone()
            } else {
                child_name
            };
            let context = ActiveContext {
                app: app_name.clone(),
                window: window_name,
                node: (child_dest, child_path),
            };
            if title_matches {
                // Strong match with the caller-provided active window title.
                return Some(context);
            }
            if (child_focused || app_matches) && app_child_fallback.is_none() {
                app_child_fallback = Some(context);
            }
        }
        if let Some(context) = app_child_fallback {
            if app_matches && active.is_some_and(|w| !w.title.trim().is_empty()) {
                // App matched the X11/XWayland active window; use its first
                // window frame when the title did not match any child.
                return Some(context);
            }
            if fallback.is_none() {
                fallback = Some(context);
            }
        }
        if root_focused && fallback.is_none() {
            let window_name = if app_name.trim().is_empty() {
                "window".to_string()
            } else {
                app_name.clone()
            };
            fallback = Some(ActiveContext {
                app: app_name.clone(),
                window: window_name,
                node: (app_dest, app_path),
            });
        }
    }
    fallback
}

async fn active_window_async(conn: &Connection) -> Option<WindowInfo> {
    let a11y = accessibility_connection(conn).await?;
    let mut fallback: Option<WindowInfo> = None;
    for (app_dest, app_path) in registry_apps(&a11y).await {
        let app_name = fetch_name(&a11y, &app_dest, &app_path)
            .await
            .unwrap_or_default();
        let root_state = fetch_state(&a11y, &app_dest, &app_path)
            .await
            .unwrap_or_default();
        let children = fetch_children(&a11y, &app_dest, &app_path).await;
        for (child_dest, child_path) in children {
            let state = fetch_state(&a11y, &child_dest, &child_path)
                .await
                .unwrap_or_default();
            if state_active_or_focused(&state) {
                let title = fetch_name(&a11y, &child_dest, &child_path)
                    .await
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| app_name.clone());
                let bounds = fetch_extents(&a11y, &child_dest, &child_path).await;
                return Some(WindowInfo {
                    app: if app_name.trim().is_empty() {
                        title.clone()
                    } else {
                        app_name
                    },
                    title,
                    bounds,
                });
            }
        }
        if state_active_or_focused(&root_state) && fallback.is_none() {
            let title = fetch_name(&a11y, &app_dest, &app_path)
                .await
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| app_name.clone());
            let bounds = fetch_extents(&a11y, &app_dest, &app_path).await;
            fallback = Some(WindowInfo {
                app: if app_name.trim().is_empty() {
                    title.clone()
                } else {
                    app_name
                },
                title,
                bounds,
            });
        }
    }
    fallback
}

async fn read_control_map_async(
    session: &Connection,
    display: &DisplayGeometry,
    active: Option<&WindowInfo>,
) -> Option<ControlMap> {
    let a11y = accessibility_connection(session).await?;
    let ctx = find_active_context(&a11y, active).await?;

    let mut visited: HashSet<(String, String)> = HashSet::new();
    let mut queue: VecDeque<(String, String, usize)> = VecDeque::new();
    queue.push_back((ctx.node.0.clone(), ctx.node.1.clone(), 0));
    let mut nodes: Vec<AtspiNode> = Vec::new();
    let mut visited_count = 0usize;

    while let Some((dest, path, depth)) = queue.pop_front() {
        if visited_count >= MAX_ATSPI_NODES || depth > MAX_ATSPI_DEPTH {
            break;
        }
        if !is_valid_child(&dest, &path) || !visited.insert((dest.clone(), path.clone())) {
            continue;
        }
        visited_count += 1;

        let children = fetch_children(&a11y, &dest, &path).await;
        if let Some(role) = fetch_role(&a11y, &dest, &path).await {
            if let Some(name) = fetch_name(&a11y, &dest, &path).await {
                let bounds = fetch_extents(&a11y, &dest, &path).await;
                nodes.push(AtspiNode {
                    id: format!("{dest}:{path}"),
                    role,
                    name,
                    bounds,
                });
            }
        }
        for (child_dest, child_path) in children {
            queue.push_back((child_dest, child_path, depth + 1));
        }
    }

    control_map_from_nodes(&ctx.app, &ctx.window, &nodes, display)
}

fn run_bounded<T, F>(future: F) -> Option<T>
where
    F: Future<Output = Option<T>>,
{
    let budget_ms = std::env::var("SKY_ATSPI_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(|ms| ms.clamp(50, 5000))
        .unwrap_or(ATSPI_TIME_BUDGET.as_millis() as u64);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime.block_on(async {
        timeout(Duration::from_millis(budget_ms), future)
            .await
            .ok()
            .flatten()
    })
}

/// Read the focused application/window control map from AT-SPI. Returns `None`
/// on any connectivity, timeout or missing-focus condition.
pub fn read_control_map(
    display: &DisplayGeometry,
    active: Option<&WindowInfo>,
) -> Option<ControlMap> {
    run_bounded(async {
        let conn = Connection::session().await.ok()?;
        read_control_map_async(&conn, display, active).await
    })
}

/// Detect the focused application window via AT-SPI (active/focused state).
/// Used as active-window fallback when X11/EWMH is unavailable (Wayland-native).
pub fn active_window() -> Option<WindowInfo> {
    run_bounded(async {
        let conn = Connection::session().await.ok()?;
        active_window_async(&conn).await
    })
}

/// Probe summary: report AT-SPI app count from the real accessibility bus
/// without walking the full tree. Returns `None` when the bus is unreachable.
pub fn probe_apps() -> Option<usize> {
    run_bounded(async {
        let session = Connection::session().await.ok()?;
        let a11y = accessibility_connection(&session).await?;
        Some(registry_apps(&a11y).await.len())
    })
}

/// Parse a D-Bus object path string (helper shared by tests).
pub fn valid_object_path(path: &str) -> bool {
    ObjectPath::try_from(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{clean_name, ControlRole};

    #[test]
    fn role_mapping_covers_names_and_numeric_fallback() {
        assert_eq!(
            atspi_role_to_control_role("push button"),
            Some(ControlRole::Button)
        );
        assert_eq!(
            atspi_role_to_control_role(" Push Button "),
            Some(ControlRole::Button)
        );
        assert_eq!(atspi_role_to_control_role("link"), Some(ControlRole::Link));
        assert_eq!(
            atspi_role_to_control_role("page tab"),
            Some(ControlRole::Tab)
        );
        assert_eq!(
            atspi_role_to_control_role("radio button"),
            Some(ControlRole::Radio)
        );
        assert_eq!(
            atspi_role_to_control_role("check box"),
            Some(ControlRole::Checkbox)
        );
        assert_eq!(
            atspi_role_to_control_role("menu item"),
            Some(ControlRole::MenuItem)
        );
        assert_eq!(
            atspi_role_to_control_role("toggle button"),
            Some(ControlRole::Switch)
        );
        assert_eq!(
            atspi_role_to_control_role("text"),
            Some(ControlRole::TextField)
        );
        assert_eq!(atspi_role_to_control_role("password text"), None);
        assert_eq!(atspi_role_to_control_role(""), None);

        assert_eq!(atspi_role_id_to_control_role(43), Some(ControlRole::Button));
        assert_eq!(atspi_role_id_to_control_role(86), Some(ControlRole::Link));
        assert_eq!(atspi_role_id_to_control_role(37), Some(ControlRole::Tab));
        assert_eq!(atspi_role_id_to_control_role(44), Some(ControlRole::Radio));
        assert_eq!(
            atspi_role_id_to_control_role(7),
            Some(ControlRole::Checkbox)
        );
        assert_eq!(
            atspi_role_id_to_control_role(35),
            Some(ControlRole::MenuItem)
        );
        assert_eq!(atspi_role_id_to_control_role(61), Some(ControlRole::Switch));
        assert_eq!(atspi_role_id_to_control_role(60), None); // text
    }

    #[test]
    fn state_bits_detect_active_and_focused() {
        let mut focused = vec![0u32; 2];
        focused[0] |= 1 << 12;
        assert!(state_has_bit(&focused, 12));
        assert!(state_active_or_focused(&focused));
        assert!(!state_has_bit(&focused, 1));

        let active = [1u32 << 1, 0];
        assert!(state_active_or_focused(&active));
        assert!(!state_active_or_focused(&[0, 0]));
        assert!(!state_active_or_focused(&[]));
    }

    #[test]
    fn child_filter_drops_null_references() {
        assert!(is_valid_child(":1.5", "/org/a11y/atspi/accessible/1"));
        assert!(!is_valid_child(":1.5", "/org/a11y/atspi/null"));
        assert!(!is_valid_child("", "/org/a11y/atspi/accessible/1"));
        assert!(!is_valid_child(":1.5", "relative/path"));
        assert!(!is_valid_child(":1.5", ""));
        assert!(valid_object_path("/org/a11y/atspi/accessible/root"));
        assert!(!valid_object_path("not/a/path"));
    }

    #[test]
    fn node_snapshot_redacts_bounds_filters_and_caps() {
        let display = DisplayGeometry {
            x: 0,
            y: 0,
            width: 1000,
            height: 1000,
            scale: 1.0,
            name: "test".into(),
        };
        let mut nodes = vec![
            AtspiNode {
                id: "n1".into(),
                role: ControlRole::Button,
                name: " Save ".into(),
                bounds: Some(RectPx {
                    x: 100,
                    y: 200,
                    w: 100,
                    h: 50,
                }),
            },
            AtspiNode {
                id: "n2".into(),
                role: ControlRole::Button,
                name: "user@example.com".into(),
                bounds: Some(RectPx {
                    x: 0,
                    y: 0,
                    w: 100,
                    h: 50,
                }),
            },
            AtspiNode {
                id: "n3".into(),
                role: ControlRole::Checkbox,
                name: "123456".into(),
                bounds: Some(RectPx {
                    x: 0,
                    y: 0,
                    w: 100,
                    h: 50,
                }),
            },
            AtspiNode {
                id: "n4".into(),
                role: ControlRole::Button,
                name: "Missing bounds".into(),
                bounds: None,
            },
        ];
        // Fill with extra duplicate nodes to exercise the cap.
        for i in 0..200 {
            nodes.push(AtspiNode {
                id: format!("extra{i}"),
                role: ControlRole::Link,
                name: format!("Link {i}"),
                bounds: Some(RectPx {
                    x: 10,
                    y: 10,
                    w: 40,
                    h: 20,
                }),
            });
        }
        let map = control_map_from_nodes("Demo", "Demo Window", &nodes, &display).unwrap();
        // Raw snapshot takes the first 128 controls, then from_snapshot drops
        // the two secret-like labels, leaving 126 public controls.
        assert_eq!(map.controls.len(), MAX_SNAPSHOT_CONTROLS - 2);
        assert!(map.controls.len() <= MAX_SNAPSHOT_CONTROLS);
        assert_eq!(map.controls[0].name, "Save");
        assert_eq!((map.controls[0].x, map.controls[0].y), (150.0, 225.0));
        assert!(map.controls.iter().all(|c| c.name != "user@example.com"));
        assert!(map.controls.iter().all(|c| c.name != "123456"));
        // Off-display and tiny nodes are dropped by ControlMap::from_snapshot.
        let outside = vec![AtspiNode {
            id: "off".into(),
            role: ControlRole::Button,
            name: "Outside".into(),
            bounds: Some(RectPx {
                x: 5000,
                y: 5000,
                w: 100,
                h: 50,
            }),
        }];
        let map = control_map_from_nodes("Demo", "W", &outside, &display).unwrap();
        assert!(map.controls.is_empty());
        assert!(control_map_from_nodes("Demo", "  ", &nodes, &display).is_none());
        assert_eq!(clean_name("Save"), "Save");
    }

    #[test]
    #[ignore = "live AT-SPI smoke; set SKY_LIVE=1 on a desktop session"]
    fn live_atspi_probe_focused_window_and_control_map() {
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        assert!(probe_apps().is_some(), "AT-SPI bus should be reachable");
        let active = active_window();
        if let Some(window) = &active {
            assert!(!window.app.trim().is_empty() || !window.title.trim().is_empty());
        }
        let display = DisplayGeometry::new(0, 0, 2560, 1440, 1.0);
        let started = std::time::Instant::now();
        if let Some(map) = read_control_map(&display, active.as_ref()) {
            assert!(map.controls.len() <= MAX_SNAPSHOT_CONTROLS);
            for control in &map.controls {
                assert!(!control.name.contains('@'));
                assert!(!control.name.contains("123456"));
                assert!(control.x >= 0.0 && control.x <= 1000.0);
                assert!(control.y >= 0.0 && control.y <= 1000.0);
            }
        }
        assert!(
            started.elapsed() < std::time::Duration::from_millis(1500),
            "bounded AT-SPI walk took {:?}",
            started.elapsed()
        );
    }

    #[test]
    #[ignore = "live AT-SPI controlled GTK3 fixture smoke; set SKY_LIVE=1"]
    fn live_atspi_controlled_gtk_fixture_control_map() {
        use std::process::{Command, Stdio};
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        if crate::linux::find_in_path("python3").is_none()
            || crate::linux::LinuxDriver::detect().is_err()
        {
            eprintln!("controlled AT-SPI fixture skipped: python3 or X11/XWayland unavailable");
            return;
        }
        let preflight = Command::new("python3")
            .args([
                "-c",
                "import gi; gi.require_version('Gtk','3.0'); from gi.repository import Gtk",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !matches!(preflight, Ok(status) if status.success()) {
            eprintln!("controlled AT-SPI fixture skipped: python3 GI Gtk 3.0 unavailable");
            return;
        }
        // Controlled fixture only: a throwaway GTK3 window with two buttons.
        // Under GDK_BACKEND=x11 GTK reports screen-global AT-SPI extents;
        // Wayland-native GTK reports window-local extents (documented limit).
        const FIXTURE: &str = r#"
import gi
gi.require_version('Gtk','3.0')
from gi.repository import Gtk, GLib
w = Gtk.Window(title='Sky AT-SPI Probe')
w.set_default_size(320, 180)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
box.pack_start(Gtk.Label(label='Sky controlled fixture'), True, True, 0)
row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
row.pack_start(Gtk.Button(label='SkyCancel'), True, True, 0)
row.pack_start(Gtk.Button(label='SkyOK'), True, True, 0)
box.pack_start(row, True, True, 0)
w.add(box)
w.connect('destroy', Gtk.main_quit)
GLib.timeout_add_seconds(10, Gtk.main_quit)
w.show_all()
Gtk.main()
"#;
        let child = Command::new("python3")
            .arg("-c")
            .arg(FIXTURE)
            .env("GDK_BACKEND", "x11")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(err) => {
                eprintln!("controlled AT-SPI fixture skipped: spawn failed: {err}");
                return;
            }
        };
        let active = WindowInfo {
            app: "Sky AT-SPI Probe".into(),
            title: "Sky AT-SPI Probe".into(),
            bounds: None,
        };
        // Include all X11/XWayland monitor coordinates for this fixture test;
        // production passes the driver's primary display geometry.
        let display = DisplayGeometry::new(0, 0, 5000, 3000, 1.0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut found = None;
        while std::time::Instant::now() < deadline {
            if let Some(map) = read_control_map(&display, Some(&active)) {
                let has_ok = map
                    .controls
                    .iter()
                    .any(|c| c.role == ControlRole::Button && c.name == "SkyOK");
                let has_cancel = map
                    .controls
                    .iter()
                    .any(|c| c.role == ControlRole::Button && c.name == "SkyCancel");
                if has_ok && has_cancel {
                    found = Some(map);
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        let _ = child.kill();
        let _ = child.wait();
        let map = found.expect("controlled GTK3 fixture did not expose SkyOK/SkyCancel via AT-SPI");
        assert!(map.controls.len() <= MAX_SNAPSHOT_CONTROLS);
        for control in &map.controls {
            assert!(!control.name.contains('@'));
            assert!(control.x >= 0.0 && control.x <= 1000.0);
            assert!(control.y >= 0.0 && control.y <= 1000.0);
        }
        let ok = map
            .controls
            .iter()
            .find(|c| c.name == "SkyOK")
            .expect("SkyOK button");
        let cancel = map
            .controls
            .iter()
            .find(|c| c.name == "SkyCancel")
            .expect("SkyCancel button");
        assert_eq!(ok.role, ControlRole::Button);
        assert_eq!(cancel.role, ControlRole::Button);
        assert_ne!((ok.x, ok.y), (cancel.x, cancel.y));
    }
}
