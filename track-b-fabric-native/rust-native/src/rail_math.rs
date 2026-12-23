//! Exact Rust port of MTR 4.0.5 `org.mtr.core.data.RailMath`.
//! Matches Java bytecode of `RailMath.render`, `renderSegment`, `getPositionXZ`,
//! `getPositionY`, and `getVTheta` to IEEE-754 double precision.

/// Matches `org.mtr.core.data.Rail$Shape` ordinals:
/// 0 = QUADRATIC, 1 = TWO_RADII, 2 = CABLE.
pub const SHAPE_QUADRATIC: i32 = 0;
pub const SHAPE_TWO_RADII: i32 = 1;
pub const SHAPE_CABLE: i32 = 2;

/// Packed POD descriptor of one `RailMath` instance.
/// Layout matches the flat binary record transferred via Direct ByteBuffer (128 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RailMathDesc {
    pub h1: f64,
    pub k1: f64,
    pub h2: f64,
    pub k2: f64,
    pub r1: f64,
    pub r2: f64,
    pub t_start1: f64,
    pub t_end1: f64,
    pub t_start2: f64,
    pub t_end2: f64,
    pub vertical_radius: f64,
    pub y_start: i64,
    pub y_end: i64,
    /// Bit 0: reverse_t1, Bit 1: reverse_t2, Bit 2: is_straight1, Bit 3: is_straight2
    pub flags: i32,
    /// 0 = QUADRATIC, 1 = TWO_RADII, 2 = CABLE
    pub shape: i32,
    /// Optional packed light or rail index metadata (used in batch tessellation)
    pub light: u32,
    pub _pad: u32,
}

impl RailMathDesc {
    #[inline(always)]
    pub fn reverse_t1(&self) -> bool {
        (self.flags & 1) != 0
    }
    #[inline(always)]
    pub fn reverse_t2(&self) -> bool {
        (self.flags & 2) != 0
    }
    #[inline(always)]
    pub fn is_straight1(&self) -> bool {
        (self.flags & 4) != 0
    }
    #[inline(always)]
    pub fn is_straight2(&self) -> bool {
        (self.flags & 8) != 0
    }

    #[inline(always)]
    pub fn is_valid(&self) -> bool {
        self.h1 != 0.0
            || self.k1 != 0.0
            || self.h2 != 0.0
            || self.k2 != 0.0
            || self.r1 != 0.0
            || self.r2 != 0.0
            || self.t_start1 != 0.0
            || self.t_start2 != 0.0
            || self.t_end1 != 0.0
            || self.t_end2 != 0.0
    }

    #[inline(always)]
    pub fn get_length(&self) -> f64 {
        (self.t_end1 - self.t_start1).abs() + (self.t_end2 - self.t_start2).abs()
    }

    #[inline(always)]
    fn get_v_theta(&self) -> f64 {
        let dy = (self.y_end - self.y_start).abs() as f64;
        let len = self.get_length();
        2.0 * (((dy * dy - 4.0 * self.vertical_radius * dy + len * len).sqrt() - len)
            .atan2(dy - 4.0 * self.vertical_radius))
    }

    /// Exact match to `RailMath.getPositionY(double rawValue)`.
    #[inline]
    pub fn get_position_y(&self, raw_value: f64) -> f64 {
        if self.y_start == self.y_end {
            return self.y_start as f64;
        }
        let length = self.get_length();
        match self.shape {
            SHAPE_TWO_RADII => {
                if self.vertical_radius <= 0.0 {
                    return (raw_value / length) * ((self.y_end - self.y_start) as f64)
                        + (self.y_start as f64);
                }
                let v_theta = self.get_v_theta();
                let x_arc = v_theta.sin() * self.vertical_radius;
                let y_arc = (1.0 - v_theta.cos()) * self.vertical_radius;
                let sign: f64 = if self.y_start < self.y_end { 1.0 } else { -1.0 };
                if raw_value < x_arc {
                    sign * (self.vertical_radius
                        - (self.vertical_radius * self.vertical_radius - raw_value * raw_value)
                            .sqrt())
                        + (self.y_start as f64)
                } else if raw_value > length - x_arc {
                    let dx = length - raw_value;
                    -sign
                        * (self.vertical_radius
                            - (self.vertical_radius * self.vertical_radius - dx * dx).sqrt())
                        + (self.y_end as f64)
                } else {
                    let dy_abs = (self.y_end - self.y_start).abs() as f64;
                    sign * (((raw_value - x_arc) / (length - 2.0 * x_arc))
                        * (dy_abs - 2.0 * y_arc)
                        + y_arc)
                        + (self.y_start as f64)
                }
            }
            SHAPE_CABLE => {
                if raw_value < 0.5 {
                    return self.y_start as f64;
                }
                if raw_value > length - 0.5 {
                    return self.y_end as f64;
                }
                let x = raw_value - 0.5;
                let span = length - 1.0;
                let linear =
                    (self.y_start as f64) + ((self.y_end - self.y_start) as f64) * x / span;
                let dip = span * span / 4.0 / 1000.0;
                let scale = if dip > 8.0 { 8.0 / dip } else { 1.0 };
                linear + scale * (x - span) * x / 1000.0
            }
            _ => {
                // QUADRATIC (default)
                let half = length / 2.0;
                if raw_value < half {
                    let a = ((self.y_end - self.y_start) as f64) / 2.0;
                    let base = self.y_start as f64;
                    a * raw_value * raw_value / (half * half) + base
                } else {
                    let a = ((self.y_start - self.y_end) as f64) / 2.0;
                    let base = self.y_end as f64;
                    let x = length - raw_value;
                    a * x * x / (half * half) + base
                }
            }
        }
    }

    /// Exact match to `RailMath.getPositionXZ(h, k, r, t, radiusOffset, isStraight)`.
    #[inline(always)]
    pub fn get_position_xz(
        h: f64,
        k: f64,
        r: f64,
        t: f64,
        radius_offset: f64,
        is_straight: bool,
    ) -> (f64, f64) {
        if is_straight {
            let x_r = if h.abs() >= 0.5 && k.abs() >= 0.5 {
                0.0
            } else {
                r
            };
            let x = h * t + k * (x_r + radius_offset) + 0.5;
            let z = k * t + h * (r - radius_offset) + 0.5;
            (x, z)
        } else {
            let angle = t / r;
            let radius = r + radius_offset;
            let x = h + radius * angle.cos() + 0.5;
            let z = k + radius * angle.sin() + 0.5;
            (x, z)
        }
    }

    /// Exact match to `RailMath.render(RenderRail, interval, offsetRadius1, offsetRadius2)`.
    #[inline]
    pub fn render<F>(
        &self,
        interval: f64,
        offset_radius1: f32,
        offset_radius2: f32,
        mut callback: F,
    ) where
        F: FnMut(f64, f64, f64, f64, f64, f64, f64, f64, f64, f64),
    {
        self.render_segment(
            self.h1,
            self.k1,
            self.r1,
            self.t_start1,
            self.t_end1,
            0.0,
            interval,
            offset_radius1,
            offset_radius2,
            self.reverse_t1(),
            self.is_straight1(),
            &mut callback,
        );
        self.render_segment(
            self.h2,
            self.k2,
            self.r2,
            self.t_start2,
            self.t_end2,
            (self.t_end1 - self.t_start1).abs(),
            interval,
            offset_radius1,
            offset_radius2,
            self.reverse_t2(),
            self.is_straight2(),
            &mut callback,
        );
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn render_segment<F>(
        &self,
        h: f64,
        k: f64,
        r: f64,
        t_start: f64,
        t_end: f64,
        t_offset: f64,
        interval: f64,
        offset_radius1: f32,
        offset_radius2: f32,
        reverse_t: bool,
        is_straight: bool,
        callback: &mut F,
    ) where
        F: FnMut(f64, f64, f64, f64, f64, f64, f64, f64, f64, f64),
    {
        let count = (t_end - t_start).abs();
        // Match Java Math.round(double) = floor(x + 0.5) for positive doubles
        let increment = if count < 0.5 || interval <= 0.0 {
            0.5
        } else {
            (count / (count + 0.5).floor()) * interval
        };

        let mut has_prev = false;
        let mut prev_pos1 = (0.0_f64, 0.0_f64);
        let mut prev_pos2 = (0.0_f64, 0.0_f64);
        let mut prev_y = 0.0_f64;

        let dir: f64 = if reverse_t { -1.0 } else { 1.0 };
        let limit = count + increment - 0.1;
        let mut i = 0.0_f64;
        while i < limit {
            let t = dir * i + t_start;
            let pos1 = Self::get_position_xz(h, k, r, t, offset_radius2 as f64, is_straight);
            let pos2 = if offset_radius2 == offset_radius1 {
                pos1
            } else {
                Self::get_position_xz(h, k, r, t, offset_radius1 as f64, is_straight)
            };
            let y = self.get_position_y(i + t_offset);

            if has_prev {
                callback(
                    prev_pos1.0,
                    prev_pos1.1,
                    prev_pos2.0,
                    prev_pos2.1,
                    pos1.0,
                    pos1.1,
                    pos2.0,
                    pos2.1,
                    prev_y,
                    y,
                );
            }
            // Note: MTR swaps prev_pos1 = pos2 and prev_pos2 = pos1 (exact bytecode lines 1608-1611)
            prev_pos1 = pos2;
            prev_pos2 = pos1;
            prev_y = y;
            has_prev = true;
            i += increment;
        }
    }

    /// Exact match to `SavedRailBase.getApproximateClosestDistance` sample floor points.
    /// Emits deduplicated consecutive `(floor(x), floor(y), floor(z))` points along `render(1.0, 0, 0)`.
    pub fn sample_platform_floor_points(&self) -> Vec<[i64; 3]> {
        let mut pts = Vec::with_capacity(64);
        let mut last = [0.0_f64; 3];
        self.render(1.0, 0.0, 0.0, |x1, z1, x2, z2, x3, z3, x4, z4, y1, y2| {
            let mx1 = (x1 + x2) / 2.0;
            let mz1 = (z1 + z2) / 2.0;
            if mx1 != last[0] || y1 != last[1] || mz1 != last[2] {
                last = [mx1, y1, mz1];
                pts.push([mx1.floor() as i64, y1.floor() as i64, mz1.floor() as i64]);
            }
            let mx2 = (x3 + x4) / 2.0;
            let mz2 = (z3 + z4) / 2.0;
            if mx2 != last[0] || y2 != last[1] || mz2 != last[2] {
                last = [mx2, y2, mz2];
                pts.push([mx2.floor() as i64, y2.floor() as i64, mz2.floor() as i64]);
            }
        });
        pts
    }
}

/// Exact match to `org.mtr.core.tool.Utilities.isBetween(pos, p1, p2, radius)`.
#[inline(always)]
pub fn is_between_pos(
    px: i64,
    py: i64,
    pz: i64,
    min_x: i64,
    min_y: i64,
    min_z: i64,
    max_x: i64,
    max_y: i64,
    max_z: i64,
    radius: i64,
) -> bool {
    px >= min_x - radius
        && px <= max_x + radius
        && py >= min_y - radius
        && py <= max_y + radius
        && pz >= min_z - radius
        && pz <= max_z + radius
}
