//! Display geometry and 0..1000 ↔ pixel coordinate mapping (primary display
//! only in v1). All model/action coordinates use origin top-left, `[0, 0]` to
//! `[1000, 1000]`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayGeometry {
    /// Global logical origin of the primary display.
    pub x: i32,
    pub y: i32,
    /// Logical size (what input APIs address).
    pub width: u32,
    pub height: u32,
    /// Device pixel ratio; physical frame size is width*scale × height*scale.
    pub scale: f32,
    pub name: String,
}

impl Default for DisplayGeometry {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 1.0,
            name: "primary".into(),
        }
    }
}

impl DisplayGeometry {
    pub fn new(x: i32, y: i32, width: u32, height: u32, scale: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
            scale: if scale > 0.0 { scale } else { 1.0 },
            name: "primary".into(),
        }
    }

    pub fn physical_width(&self) -> u32 {
        (self.width as f64 * self.scale as f64).round() as u32
    }

    pub fn physical_height(&self) -> u32 {
        (self.height as f64 * self.scale as f64).round() as u32
    }

    /// Normalized 0..1000 → global logical coordinates.
    pub fn norm_to_logical(&self, nx: f32, ny: f32) -> (f64, f64) {
        (
            self.x as f64 + (nx as f64 / 1000.0) * self.width as f64,
            self.y as f64 + (ny as f64 / 1000.0) * self.height as f64,
        )
    }

    /// Global logical coordinates → normalized 0..1000 (clamped).
    pub fn logical_to_norm(&self, gx: f64, gy: f64) -> (f32, f32) {
        let nx = (gx - self.x as f64) / self.width.max(1) as f64 * 1000.0;
        let ny = (gy - self.y as f64) / self.height.max(1) as f64 * 1000.0;
        (clamp_norm(nx), clamp_norm(ny))
    }

    /// Normalized 0..1000 → physical pixel coordinates relative to this display.
    pub fn norm_to_physical(&self, nx: f32, ny: f32) -> (f64, f64) {
        (
            nx as f64 / 1000.0 * self.physical_width() as f64,
            ny as f64 / 1000.0 * self.physical_height() as f64,
        )
    }

    /// Physical pixel coordinates relative to this display → normalized 0..1000.
    pub fn physical_to_norm(&self, px: f64, py: f64) -> (f32, f32) {
        let nx = px / self.physical_width().max(1) as f64 * 1000.0;
        let ny = py / self.physical_height().max(1) as f64 * 1000.0;
        (clamp_norm(nx), clamp_norm(ny))
    }

    /// Normalized → OS coordinates with configurable y origin. Set
    /// `origin_bottom_left` for AppKit-style coordinates.
    pub fn norm_to_os(&self, nx: f32, ny: f32, origin_bottom_left: bool) -> (f64, f64) {
        let (mut x, mut y) = self.norm_to_logical(nx, ny);
        if origin_bottom_left {
            y = self.y as f64 + (1.0 - ny as f64 / 1000.0) * self.height as f64;
            x = x.max(self.x as f64);
        }
        (x, y)
    }

    /// OS coordinates → normalized (inverse of `norm_to_os`).
    pub fn os_to_norm(&self, x: f64, y: f64, origin_bottom_left: bool) -> (f32, f32) {
        if origin_bottom_left {
            let nx = (x - self.x as f64) / self.width.max(1) as f64 * 1000.0;
            let ny = (1.0 - (y - self.y as f64) / self.height.max(1) as f64) * 1000.0;
            (clamp_norm(nx), clamp_norm(ny))
        } else {
            self.logical_to_norm(x, y)
        }
    }

    /// Convert a pixel rectangle in global display coordinates to normalized.
    /// Rectangles are clamped to the display; non-finite sizes become zero.
    pub fn rect_to_norm(&self, x: f64, y: f64, w: f64, h: f64) -> NormRect {
        let left = (x - self.x as f64) / self.width.max(1) as f64 * 1000.0;
        let top = (y - self.y as f64) / self.height.max(1) as f64 * 1000.0;
        let rw = if w.is_finite() {
            (w / self.width.max(1) as f64 * 1000.0).clamp(0.0, 1000.0)
        } else {
            0.0
        };
        let rh = if h.is_finite() {
            (h / self.height.max(1) as f64 * 1000.0).clamp(0.0, 1000.0)
        } else {
            0.0
        };
        NormRect {
            x: clamp_norm(left),
            y: clamp_norm(top),
            w: rw as f32,
            h: rh as f32,
        }
    }
}

fn clamp_norm(v: f64) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1000.0) as f32
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NormRect {
    /// Finite and inside the normalized 0..1000 display square with positive size.
    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && self.w > 0.0
            && self.h > 0.0
            && self.x >= 0.0
            && self.y >= 0.0
            && self.x + self.w <= 1000.0 + 1e-3
            && self.y + self.h <= 1000.0 + 1e-3
    }

    pub fn contains(&self, nx: f32, ny: f32) -> bool {
        nx >= self.x && ny >= self.y && nx < self.x + self.w && ny < self.y + self.h
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn overlaps(&self, other: &NormRect) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(display: DisplayGeometry, nx: f32, ny: f32) {
        let (gx, gy) = display.norm_to_logical(nx, ny);
        let (rx, ry) = display.logical_to_norm(gx, gy);
        let (gx2, gy2) = display.norm_to_logical(rx, ry);
        let dx = gx - gx2;
        let dy = gy - gy2;
        assert!(dx.abs() <= 1.0, "x error {dx} for {display:?} ({nx},{ny})");
        assert!(dy.abs() <= 1.0, "y error {dy} for {display:?} ({nx},{ny})");

        // Physical pixels: normalized → physical → normalized → physical must
        // stay within 1 physical pixel on both axes.
        let (px, py) = display.norm_to_physical(nx, ny);
        let (pnx, pny) = display.physical_to_norm(px, py);
        let (px2, py2) = display.norm_to_physical(pnx, pny);
        let perr = ((px - px2).powi(2) + (py - py2).powi(2)).sqrt();
        assert!(
            perr <= 1.0,
            "physical round trip error {perr} px ({:?}) for {display:?} ({nx},{ny})",
            (px - px2, py - py2)
        );

        // Logical → normalized → logical error in pixels.
        let back_x = display.x as f64 + rx as f64 / 1000.0 * display.width as f64;
        let back_y = display.y as f64 + ry as f64 / 1000.0 * display.height as f64;
        assert!((gx - back_x).abs() <= 1.0 && (gy - back_y).abs() <= 1.0);
    }

    #[test]
    fn mapping_round_trips_required_matrix() {
        const SIZES: [(u32, u32); 3] = [(960, 1070), (1920, 1080), (2560, 1440)];
        const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
        let points = [
            (0.0, 0.0),
            (500.0, 500.0),
            (1000.0, 1000.0),
            (123.0, 987.0),
            (333.3, 666.7),
            (999.0, 1.0),
            (250.5, 750.25),
        ];
        for (w, h) in SIZES {
            for scale in SCALES {
                let d = DisplayGeometry::new(0, 0, w, h, scale);
                assert_eq!(d.physical_width(), (w as f64 * scale as f64).round() as u32);
                assert_eq!(
                    d.physical_height(),
                    (h as f64 * scale as f64).round() as u32
                );
                for (nx, ny) in points {
                    round_trip(d.clone(), nx, ny);
                }
            }
        }
    }

    #[test]
    fn mapping_round_trips_odd_sizes_and_offsets() {
        let sizes = [
            (1366, 768, 1.0),
            (1537, 863, 1.25),
            (1711, 999, 1.75),
            (801, 601, 1.5),
            (3201, 1801, 1.25),
        ];
        for (w, h, s) in sizes {
            let d = DisplayGeometry::new(0, 0, w, h, s);
            for (nx, ny) in [
                (0.0, 0.0),
                (500.0, 500.0),
                (1000.0, 1000.0),
                (123.0, 987.0),
                (333.3, 666.7),
                (999.0, 1.0),
            ] {
                round_trip(d.clone(), nx, ny);
            }
        }
        let offset = DisplayGeometry::new(-1920, 120, 1920, 1080, 1.25);
        for (nx, ny) in [(0.0, 0.0), (500.0, 500.0), (1000.0, 1000.0), (42.0, 73.0)] {
            round_trip(offset.clone(), nx, ny);
        }
    }

    #[test]
    fn origin_offset_and_clamping() {
        let d = DisplayGeometry::new(100, 50, 800, 600, 2.0);
        let (x, y) = d.norm_to_logical(500.0, 500.0);
        assert_eq!((x, y), (500.0, 350.0));
        let (nx, ny) = d.logical_to_norm(500.0, 350.0);
        assert_eq!((nx, ny), (500.0, 500.0));
        let (cx, cy) = d.logical_to_norm(-500.0, 5000.0);
        assert_eq!((cx, cy), (0.0, 1000.0));
    }

    #[test]
    fn macos_y_direction_inverse() {
        let d = DisplayGeometry::new(0, 0, 1440, 900, 2.0);
        let (x, y) = d.norm_to_os(250.0, 100.0, true);
        assert_eq!(x, 360.0);
        assert_eq!(y, 810.0); // near top of screen: bottom-left origin
        let (nx, ny) = d.os_to_norm(x, y, true);
        assert!((nx - 250.0).abs() < 0.01);
        assert!((ny - 100.0).abs() < 0.01);
        let (tx, ty) = d.norm_to_os(250.0, 100.0, false);
        assert_eq!((tx, ty), (360.0, 90.0));
    }

    #[test]
    fn rect_normalization_and_overlap() {
        let d = DisplayGeometry::new(0, 0, 1000, 500, 1.0);
        let r = d.rect_to_norm(100.0, 50.0, 200.0, 100.0);
        assert_eq!(
            r,
            NormRect {
                x: 100.0,
                y: 100.0,
                w: 200.0,
                h: 200.0
            }
        );
        assert!(r.contains(150.0, 150.0));
        assert!(!r.contains(300.0, 100.0));
        assert!(r.overlaps(&NormRect {
            x: 250.0,
            y: 250.0,
            w: 100.0,
            h: 100.0
        }));
        assert!(!r.overlaps(&NormRect {
            x: 0.0,
            y: 0.0,
            w: 50.0,
            h: 50.0
        }));
        assert_eq!(r.center(), (200.0, 200.0));
        assert!(r.is_valid());
        assert!(!NormRect {
            x: 900.0,
            y: 900.0,
            w: 200.0,
            h: 10.0
        }
        .is_valid());
        assert!(!NormRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 10.0
        }
        .is_valid());
        assert!(!NormRect {
            x: f32::NAN,
            y: 0.0,
            w: 10.0,
            h: 10.0
        }
        .is_valid());
        assert_eq!(
            d.rect_to_norm(f64::NAN, 0.0, f64::INFINITY, -5.0),
            r_empty()
        );
    }

    fn r_empty() -> NormRect {
        NormRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        }
    }

    #[test]
    fn bar_overlap_uses_normalized_rectangles() {
        // Capsule bar near top center (e.g. x 300..700, y 0..6) and a target
        // button inside it vs one below it.
        let bar = NormRect {
            x: 300.0,
            y: 0.0,
            w: 400.0,
            h: 60.0,
        };
        let target_under = NormRect {
            x: 450.0,
            y: 30.0,
            w: 80.0,
            h: 20.0,
        };
        let target_below = NormRect {
            x: 450.0,
            y: 400.0,
            w: 80.0,
            h: 20.0,
        };
        assert!(target_under.overlaps(&bar));
        assert!(!target_below.overlaps(&bar));
        // Touching edges do not count as overlap.
        let touching = NormRect {
            x: 300.0,
            y: 60.0,
            w: 100.0,
            h: 20.0,
        };
        assert!(!touching.overlaps(&bar));
    }
}
