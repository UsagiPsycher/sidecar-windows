//! Synthetic test image drawn straight into I420 planes.
//!
//! What it shows, so a tester can check the client by eye:
//! - a 64 px grid on a colour gradient: any scaling or cropping by the client is visible;
//! - a white bar sweeping left to right: smoothness and frame drops;
//! - a crosshair at the last mouse position from the client, with a box whose colour shows
//!   the pressed buttons (left red, right blue, middle green): input round trip;
//! - top-left, 8 squares: the HID code of the last key pressed, in binary (white = 1);
//! - on the right edge, a marker that moves with the accumulated vertical scroll.

#[derive(Debug, Clone, Copy, Default)]
pub struct InputState {
    pub x: f64,
    pub y: f64,
    /// Bit 0 left, bit 1 right, bit 2 middle.
    pub buttons: u8,
    pub last_key: u16,
    pub keys_down: u32,
    pub scroll_y: f64,
}

pub struct Pattern {
    pub width: usize,
    pub height: usize,
    base_y: Vec<u8>,
    base_u: Vec<u8>,
    base_v: Vec<u8>,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

const WHITE: u8 = 235;
const BLACK: u8 = 16;

impl Pattern {
    pub fn new(width: usize, height: usize) -> Self {
        assert!(width.is_multiple_of(2) && height.is_multiple_of(2));
        let (cw, ch) = (width / 2, height / 2);
        let mut base_y = vec![0u8; width * height];
        for row in 0..height {
            for col in 0..width {
                let grid = col % 64 == 0 || row % 64 == 0;
                base_y[row * width + col] = if grid { 180 } else { 60 + ((col + row) * 80 / (width + height)) as u8 };
            }
        }
        let mut base_u = vec![0u8; cw * ch];
        let mut base_v = vec![0u8; cw * ch];
        for row in 0..ch {
            for col in 0..cw {
                base_u[row * cw + col] = 90 + (row * 76 / ch) as u8;
                base_v[row * cw + col] = 90 + (col * 76 / cw) as u8;
            }
        }
        Pattern { width, height, y: base_y.clone(), u: base_u.clone(), v: base_v.clone(), base_y, base_u, base_v }
    }

    fn fill(&mut self, x0: usize, y0: usize, w: usize, h: usize, luma: u8, chroma: Option<(u8, u8)>) {
        let x1 = (x0 + w).min(self.width);
        let y1 = (y0 + h).min(self.height);
        for row in y0.min(y1)..y1 {
            self.y[row * self.width + x0.min(x1)..row * self.width + x1].fill(luma);
        }
        if let Some((cu, cv)) = chroma {
            let cw = self.width / 2;
            for row in (y0 / 2)..y1.div_ceil(2).min(self.height / 2) {
                for col in (x0 / 2)..x1.div_ceil(2).min(cw) {
                    self.u[row * cw + col] = cu;
                    self.v[row * cw + col] = cv;
                }
            }
        }
    }

    pub fn draw(&mut self, frame_no: u64, input: &InputState) {
        self.y.copy_from_slice(&self.base_y);
        self.u.copy_from_slice(&self.base_u);
        self.v.copy_from_slice(&self.base_v);
        let (w, h) = (self.width, self.height);

        let bar_x = (frame_no as usize * 8) % w;
        self.fill(bar_x, 0, 24, h, WHITE, Some((128, 128)));

        let cx = (input.x.clamp(0.0, 1.0) * (w - 1) as f64) as usize;
        let cy = (input.y.clamp(0.0, 1.0) * (h - 1) as f64) as usize;
        self.fill(0, cy, w, 2, BLACK, None);
        self.fill(cx, 0, 2, h, BLACK, None);
        let color = match input.buttons {
            0 => None,
            b if b & 1 != 0 => Some((90, 240)),  // red
            b if b & 2 != 0 => Some((240, 110)), // blue
            _ => Some((54, 34)),                 // green
        };
        if let Some(c) = color {
            self.fill(cx.saturating_sub(20), cy.saturating_sub(20), 40, 40, 128, Some(c));
        }

        for bit in 0..8 {
            let on = input.last_key & (1 << (7 - bit)) != 0;
            self.fill(16 + bit * 28, 16, 24, 24, if on { WHITE } else { BLACK }, Some((128, 128)));
        }
        if input.keys_down > 0 {
            self.fill(16, 44, 8 * 28 - 4, 6, WHITE, Some((54, 34)));
        }

        let sy = (input.scroll_y.rem_euclid(h as f64)) as usize;
        self.fill(w - 12, sy.min(h - 8), 12, 8, WHITE, Some((240, 110)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_without_panicking_at_edges() {
        let mut p = Pattern::new(640, 480);
        for (x, y) in [(0.0, 0.0), (1.0, 1.0), (0.999, 0.001), (2.0, -1.0)] {
            p.draw(1000, &InputState { x, y, buttons: 7, last_key: 0xE3, keys_down: 1, scroll_y: -5000.0 });
        }
        assert_eq!(p.y.len(), 640 * 480);
        assert_eq!(p.u.len(), 320 * 240);
    }
}
