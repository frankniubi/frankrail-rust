//! Exact Rust port of `org.mtr.core.data.RailMath` (both MTR 4.0.5 and upstream tilt extensions).
//!
//! Matches Java's IEEE-754 arithmetic, `(float)` angle rotation cast, bounding-box sampling,
//! curve segmentation (straight, 2-circle S-curve, segment+circle, circle+segment), and
//! vertical elevation profiles (`QUADRATIC`, `TWO_RADII`, `CABLE`).

use crate::types::{
    clamp_safe_f64, java_round_f64, Angle, Position, RailShape, Vector,
};
use serde::{Deserialize, Serialize};

const ACCEPT_THRESHOLD: f64 = 1e-4;
const CABLE_CURVATURE_SCALE: f64 = 1000.0;
const MAX_CABLE_DIP: f64 = 8.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RailMath {
    pub min_x: i64,
    pub min_y: i64,
    pub min_z: i64,
    pub max_x: i64,
    pub max_y: i64,
    pub max_z: i64,

    pub shape: RailShape,
    pub vertical_radius: f64,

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
    pub y_start: i64,
    pub y_end: i64,
    pub reverse_t1: bool,
    pub reverse_t2: bool,
    pub is_straight1: bool,
    pub is_straight2: bool,
}

impl RailMath {
    /// Construct `RailMath` identically to `org.mtr.core.data.RailMath(pos1, angle1, pos2, angle2, shape, verticalRadius)`.
    /// Note: Caller must already have ordered `(pos1, angle1)` and `(pos2, angle2)` according to `reverse_positions`
    /// (i.e. `Rail::new` swaps them if `position1 > position2`).
    pub fn new(
        position1: Position,
        angle1: Angle,
        position2: Position,
        angle2: Angle,
        shape: RailShape,
        vertical_radius: f64,
    ) -> Self {
        let x_start = position1.x as f64;
        let z_start = position1.z as f64;
        let x_end = position2.x as f64;
        let z_end = position2.z as f64;

        let vec_diff = Vector::new(x_end - x_start, 0.0, z_end - z_start);
        // Critical: Java casts `angle1.angleRadians` to `float` before `rotateY`!
        let vec_diff_rotated = vec_diff.rotate_y((angle1.angle_radians() as f32) as f64);

        let delta_forward = vec_diff_rotated.z;
        let delta_side = vec_diff_rotated.x;

        let (
            h1,
            k1,
            h2,
            k2,
            r1,
            r2,
            t_start1,
            t_end1,
            t_start2,
            t_end2,
            reverse_t1,
            reverse_t2,
            is_straight1,
            is_straight2,
        );

        if angle1.is_parallel(angle2) {
            if delta_forward.abs() < ACCEPT_THRESHOLD {
                // Case 1a: single straight segment
                h1 = angle1.cos();
                k1 = angle1.sin();
                if h1.abs() >= 0.5 && k1.abs() >= 0.5 {
                    r1 = (h1 * z_start - k1 * x_start) / h1 / h1;
                    t_start1 = x_start / h1;
                    t_end1 = x_end / h1;
                } else {
                    let divisor = angle1.add(angle1).cos();
                    r1 = (h1 * z_start - k1 * x_start) / divisor;
                    t_start1 = (h1 * x_start - k1 * z_start) / divisor;
                    t_end1 = (h1 * x_end - k1 * z_end) / divisor;
                }
                h2 = 0.0;
                k2 = 0.0;
                r2 = 0.0;
                reverse_t1 = t_start1 > t_end1;
                reverse_t2 = false;
                is_straight1 = true;
                is_straight2 = true;
                t_start2 = 0.0;
                t_end2 = 0.0;
            } else if delta_side.abs() > ACCEPT_THRESHOLD {
                // Case 1b: two circular arcs (S-curve)
                let radius =
                    (delta_forward * delta_forward + delta_side * delta_side) / (4.0 * delta_forward);
                r1 = radius.abs();
                r2 = r1;
                h1 = x_start - radius * angle1.sin();
                k1 = z_start + radius * angle1.cos();
                h2 = x_end - radius * angle2.sin();
                k2 = z_end + radius * angle2.cos();
                reverse_t1 = (delta_forward < 0.0) != (delta_side < 0.0);
                reverse_t2 = !reverse_t1;
                t_start1 = Self::get_t_bounds(x_start, h1, z_start, k1, r1);
                t_end1 = Self::get_t_bounds_wrapped(
                    x_start + vec_diff.x / 2.0,
                    h1,
                    z_start + vec_diff.z / 2.0,
                    k1,
                    r1,
                    t_start1,
                    reverse_t1,
                );
                t_start2 = Self::get_t_bounds(
                    x_start + vec_diff.x / 2.0,
                    h2,
                    z_start + vec_diff.z / 2.0,
                    k2,
                    r2,
                );
                t_end2 = Self::get_t_bounds_wrapped(x_end, h2, z_end, k2, r2, t_start2, reverse_t2);
                is_straight1 = false;
                is_straight2 = false;
            } else {
                // Banned perpendicular parallel node
                h1 = 0.0;
                k1 = 0.0;
                h2 = 0.0;
                k2 = 0.0;
                r1 = 0.0;
                r2 = 0.0;
                t_start1 = 0.0;
                t_start2 = 0.0;
                t_end1 = 0.0;
                t_end2 = 0.0;
                reverse_t1 = false;
                reverse_t2 = false;
                is_straight1 = true;
                is_straight2 = true;
            }
        } else {
            // Case 3: non-parallel angles
            let new_angle1 = if vec_diff_rotated.x < -ACCEPT_THRESHOLD {
                angle1.opposite()
            } else {
                angle1
            };
            let new_angle2 = if angle2.cos() * vec_diff.x + angle2.sin() * vec_diff.z
                < -ACCEPT_THRESHOLD
            {
                angle2.opposite()
            } else {
                angle2
            };
            let angle_forward = delta_forward.atan2(delta_side);
            let rail_angle_diff = new_angle2.sub(new_angle1);
            let angle_diff = rail_angle_diff.angle_radians();

            if java_signum(angle_forward) == java_signum(angle_diff) {
                let abs_angle_forward = angle_forward.abs();
                if abs_angle_forward - (angle_diff / 2.0).abs() < ACCEPT_THRESHOLD {
                    // Segment First
                    let offset_side = (delta_forward / rail_angle_diff.half_tan()).abs();
                    let remaining_side = delta_side - offset_side;
                    let delta_x_end = x_start + remaining_side * new_angle1.cos();
                    let delta_z_end = z_start + remaining_side * new_angle1.sin();
                    h1 = new_angle1.cos();
                    k1 = new_angle1.sin();
                    if h1.abs() >= 0.5 && k1.abs() >= 0.5 {
                        r1 = (h1 * z_start - k1 * x_start) / h1 / h1;
                        t_start1 = x_start / h1;
                        t_end1 = delta_x_end / h1;
                    } else {
                        let divisor = new_angle1.add(new_angle1).cos();
                        r1 = (h1 * z_start - k1 * x_start) / divisor;
                        t_start1 = (h1 * x_start - k1 * z_start) / divisor;
                        t_end1 = (h1 * delta_x_end - k1 * delta_z_end) / divisor;
                    }
                    is_straight1 = true;
                    reverse_t1 = t_start1 > t_end1;

                    let radius = delta_forward / (1.0 - rail_angle_diff.cos());
                    r2 = radius.abs();
                    h2 = delta_x_end - radius * new_angle1.sin();
                    k2 = delta_z_end + radius * new_angle1.cos();
                    reverse_t2 = delta_forward < 0.0;
                    t_start2 = Self::get_t_bounds(delta_x_end, h2, delta_z_end, k2, r2);
                    t_end2 =
                        Self::get_t_bounds_wrapped(x_end, h2, z_end, k2, r2, t_start2, reverse_t2);
                    is_straight2 = false;
                } else if abs_angle_forward - angle_diff.abs() < ACCEPT_THRESHOLD {
                    // Circle First
                    let cross_side = delta_forward / rail_angle_diff.tan();
                    let remaining_side = (delta_side - cross_side) * (1.0 + rail_angle_diff.cos());
                    let remaining_forward = (delta_side - cross_side) * rail_angle_diff.sin();
                    let delta_x_end = x_start + remaining_side * new_angle1.cos()
                        - remaining_forward * new_angle1.sin();
                    let delta_z_end = z_start
                        + remaining_side * new_angle1.sin()
                        + remaining_forward * new_angle1.cos();
                    let radius =
                        (delta_side - delta_forward / rail_angle_diff.tan()) / rail_angle_diff.half_tan();
                    r1 = radius.abs();
                    h1 = x_start - radius * new_angle1.sin();
                    k1 = z_start + radius * new_angle1.cos();
                    is_straight1 = false;
                    reverse_t1 = delta_forward < 0.0;
                    t_start1 = Self::get_t_bounds(x_start, h1, z_start, k1, r1);
                    t_end1 = Self::get_t_bounds_wrapped(
                        delta_x_end,
                        h1,
                        delta_z_end,
                        k1,
                        r1,
                        t_start1,
                        reverse_t1,
                    );

                    h2 = new_angle2.cos();
                    k2 = new_angle2.sin();
                    if h2.abs() >= 0.5 && k2.abs() >= 0.5 {
                        r2 = (h2 * delta_z_end - k2 * delta_x_end) / h2 / h2;
                        t_start2 = delta_x_end / h2;
                        t_end2 = x_end / h2;
                    } else {
                        let divisor = new_angle2.add(new_angle2).cos();
                        r2 = (h2 * delta_z_end - k2 * delta_x_end) / divisor;
                        t_start2 = (h2 * delta_x_end - k2 * delta_z_end) / divisor;
                        t_end2 = (h2 * x_end - k2 * z_end) / divisor;
                    }
                    is_straight2 = true;
                    reverse_t2 = t_start2 > t_end2;
                } else {
                    h1 = 0.0;
                    k1 = 0.0;
                    h2 = 0.0;
                    k2 = 0.0;
                    r1 = 0.0;
                    r2 = 0.0;
                    t_start1 = 0.0;
                    t_start2 = 0.0;
                    t_end1 = 0.0;
                    t_end2 = 0.0;
                    reverse_t1 = false;
                    reverse_t2 = false;
                    is_straight1 = true;
                    is_straight2 = true;
                }
            } else {
                h1 = 0.0;
                k1 = 0.0;
                h2 = 0.0;
                k2 = 0.0;
                r1 = 0.0;
                r2 = 0.0;
                t_start1 = 0.0;
                t_start2 = 0.0;
                t_end1 = 0.0;
                t_end2 = 0.0;
                reverse_t1 = false;
                reverse_t2 = false;
                is_straight1 = true;
                is_straight2 = true;
            }
        }

        let mut math = Self {
            min_x: 0,
            min_y: 0,
            min_z: 0,
            max_x: 0,
            max_y: 0,
            max_z: 0,
            shape,
            vertical_radius: 0.0,
            h1,
            k1,
            h2,
            k2,
            r1,
            r2,
            t_start1,
            t_end1,
            t_start2,
            t_end2,
            y_start: position1.y,
            y_end: position2.y,
            reverse_t1,
            reverse_t2,
            is_straight1,
            is_straight2,
        };

        let max_vr = math.get_max_vertical_radius();
        math.vertical_radius = java_min_f64(vertical_radius, max_vr);

        // Compute bounds matching Java RailMath constructor (render at interval 0.1, offsets 0, 0)
        // Because offsetRadius1 == 0 and offsetRadius2 == 0, all 4 corners per quad are equal to
        // prev_center and curr_center, so iterating centers directly produces bit-identical bounds
        // while avoiding redundant work.
        let mut bounds = [
            f64::MAX,
            f64::MAX,
            f64::MAX,
            -f64::MAX,
            -f64::MAX,
            -f64::MAX,
        ];
        math.render_centers(0.1, |x1, y1, z1, x2, y2, z2| {
            bounds[0] = bounds[0].min(x1).min(x2);
            bounds[1] = bounds[1].min(y1).min(y2);
            bounds[2] = bounds[2].min(z1).min(z2);
            bounds[3] = bounds[3].max(x1).max(x2);
            bounds[4] = bounds[4].max(y1).max(y2);
            bounds[5] = bounds[5].max(z1).max(z2);
        });
        math.min_x = if bounds[0] > bounds[3] {
            0
        } else {
            bounds[0].floor() as i64
        };
        math.min_y = if bounds[1] > bounds[4] {
            0
        } else {
            bounds[1].floor() as i64
        };
        math.min_z = if bounds[2] > bounds[5] {
            0
        } else {
            bounds[2].floor() as i64
        };
        math.max_x = if bounds[3] < bounds[0] {
            0
        } else {
            bounds[3].ceil() as i64
        };
        math.max_y = if bounds[4] < bounds[1] {
            0
        } else {
            bounds[4].ceil() as i64
        };
        math.max_z = if bounds[5] < bounds[2] {
            0
        } else {
            bounds[5].ceil() as i64
        };

        math
    }

    #[inline]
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

    #[inline]
    pub fn get_length1(&self) -> f64 {
        (self.t_end1 - self.t_start1).abs()
    }

    #[inline]
    pub fn get_length2(&self) -> f64 {
        (self.t_end2 - self.t_start2).abs()
    }

    #[inline]
    pub fn get_length(&self) -> f64 {
        self.get_length1() + self.get_length2()
    }

    #[inline]
    pub fn get_horizontal_radii(&self) -> (f64, f64) {
        (
            if self.is_straight1 {
                0.0
            } else {
                self.r1.abs()
            },
            if self.is_straight2 {
                0.0
            } else {
                self.r2.abs()
            },
        )
    }

    #[inline]
    pub fn get_max_vertical_radius(&self) -> f64 {
        let length = self.get_length();
        let height = (self.y_end - self.y_start) as f64;
        ((length * length + height * height) * 100.0 / (4.0 * height).abs()).floor() / 100.0
    }

    /// Evaluate 3D position along rail curve at `raw_value` meters from start (or end if `reverse`).
    #[inline]
    pub fn get_position(&self, raw_value: f64, reverse: bool) -> Vector {
        let count1 = self.get_length1();
        let count2 = self.get_length2();
        let total = count1 + count2;
        let clamped = clamp_safe_f64(raw_value, 0.0, total);
        let value = if reverse { total - clamped } else { clamped };
        let y = self.get_position_y(value);

        if value <= count1 {
            let t = (if self.reverse_t1 { -1.0 } else { 1.0 }) * value + self.t_start1;
            Self::get_position_raw(self.h1, self.k1, self.r1, t, y, 0.0, self.is_straight1)
        } else {
            let t = (if self.reverse_t2 { -1.0 } else { 1.0 }) * (value - count1) + self.t_start2;
            Self::get_position_raw(self.h2, self.k2, self.r2, t, y, 0.0, self.is_straight2)
        }
    }

    /// Analytical unit tangent vector at `raw_value` meters along the curve (respecting `reverse`).
    pub fn get_tangent(&self, raw_value: f64, reverse: bool) -> Vector {
        let count1 = self.get_length1();
        let count2 = self.get_length2();
        let total = count1 + count2;
        let clamped = clamp_safe_f64(raw_value, 0.0, total);
        let value = if reverse { total - clamped } else { clamped };

        let (dx, dz) = if value <= count1 {
            let dir = if self.reverse_t1 { -1.0 } else { 1.0 };
            let t = dir * value + self.t_start1;
            if self.is_straight1 {
                (self.h1 * dir, self.k1 * dir)
            } else if self.r1 != 0.0 {
                let theta = t / self.r1;
                (-theta.sin() * dir, theta.cos() * dir)
            } else {
                (0.0, 0.0)
            }
        } else {
            let dir = if self.reverse_t2 { -1.0 } else { 1.0 };
            let t = dir * (value - count1) + self.t_start2;
            if self.is_straight2 {
                (self.h2 * dir, self.k2 * dir)
            } else if self.r2 != 0.0 {
                let theta = t / self.r2;
                (-theta.sin() * dir, theta.cos() * dir)
            } else {
                (0.0, 0.0)
            }
        };

        // Central finite difference for dY/ds (exact for all 3 Y profiles including piecewise boundaries)
        let eps = 1e-4_f64.min(total * 0.25).max(1e-7);
        let y_a = self.get_position_y((value - eps).max(0.0));
        let y_b = self.get_position_y((value + eps).min(total));
        let ds = ((value + eps).min(total) - (value - eps).max(0.0)).max(1e-9);
        let dy = (y_b - y_a) / ds;

        let sign = if reverse { -1.0 } else { 1.0 };
        Vector::new(dx * sign, dy * sign, dz * sign).normalize()
    }

    #[inline]
    pub fn get_position_y(&self, value: f64) -> f64 {
        if self.y_start == self.y_end {
            return self.y_start as f64;
        }
        let length = self.get_length();
        let y_start = self.y_start as f64;
        let y_end = self.y_end as f64;

        match self.shape {
            RailShape::TwoRadii => {
                if self.vertical_radius <= 0.0 {
                    (value / length) * (y_end - y_start) + y_start
                } else {
                    let v_theta = self.get_v_theta();
                    let curve_length = v_theta.sin() * self.vertical_radius;
                    let curve_height = (1.0 - v_theta.cos()) * self.vertical_radius;
                    let sign = if self.y_start < self.y_end { 1.0 } else { -1.0 };

                    if value < curve_length {
                        sign * (self.vertical_radius
                            - (self.vertical_radius * self.vertical_radius - value * value).sqrt())
                            + y_start
                    } else if value > length - curve_length {
                        let r = length - value;
                        -sign
                            * (self.vertical_radius
                                - (self.vertical_radius * self.vertical_radius - r * r).sqrt())
                            + y_end
                    } else {
                        sign * (((value - curve_length) / (length - 2.0 * curve_length))
                            * ((y_end - y_start).abs() - 2.0 * curve_height)
                            + curve_height)
                            + y_start
                    }
                }
            }
            RailShape::Cable => {
                if value < 0.5 {
                    return y_start;
                } else if value > length - 0.5 {
                    return y_end;
                }
                let cable_offset = value - 0.5;
                let offset_length = length - 1.0;
                let pos_y = y_start + (y_end - y_start) * cable_offset / offset_length;
                let dip = offset_length * offset_length / 4.0 / CABLE_CURVATURE_SCALE;
                let scale = if dip > MAX_CABLE_DIP {
                    MAX_CABLE_DIP / dip
                } else {
                    1.0
                };
                pos_y + scale * (cable_offset - offset_length) * cable_offset / CABLE_CURVATURE_SCALE
            }
            RailShape::Quadratic => {
                let intercept = length / 2.0;
                let (y_change, y_initial, offset_value) = if value < intercept {
                    ((y_end - y_start) / 2.0, y_start, value)
                } else {
                    ((y_start - y_end) / 2.0, y_end, length - value)
                };
                y_change * offset_value * offset_value / (intercept * intercept) + y_initial
            }
        }
    }

    #[inline]
    fn get_v_theta(&self) -> f64 {
        let height = (self.y_end - self.y_start).abs() as f64;
        let length = self.get_length();
        2.0 * ((height * height - 4.0 * self.vertical_radius * height + length * length).sqrt()
            - length)
            .atan2(height - 4.0 * self.vertical_radius)
    }

    #[inline]
    fn get_position_raw(
        h: f64,
        k: f64,
        r: f64,
        t: f64,
        y: f64,
        radius_offset: f64,
        is_straight: bool,
    ) -> Vector {
        if is_straight {
            let x_r = if h.abs() >= 0.5 && k.abs() >= 0.5 {
                0.0
            } else {
                r
            };
            Vector::new(
                h * t + k * (x_r + radius_offset) + 0.5,
                y,
                k * t + h * (r - radius_offset) + 0.5,
            )
        } else {
            let angle = t / r;
            Vector::new(
                h + (r + radius_offset) * angle.cos() + 0.5,
                y,
                k + (r + radius_offset) * angle.sin() + 0.5,
            )
        }
    }

    #[inline]
    fn get_t_bounds(x: f64, h: f64, z: f64, k: f64, r: f64) -> f64 {
        (z - k).atan2(x - h) * r
    }

    #[inline]
    fn get_t_bounds_wrapped(
        x: f64,
        h: f64,
        z: f64,
        k: f64,
        r: f64,
        t_start: f64,
        reverse: bool,
    ) -> f64 {
        let t = Self::get_t_bounds(x, h, z, k, r);
        if t < t_start && !reverse {
            t + 2.0 * std::f64::consts::PI * r
        } else if t > t_start && reverse {
            t - 2.0 * std::f64::consts::PI * r
        } else {
            t
        }
    }

    /// Centerline render traversal matching Java `RailMath.render(cb, interval, 0, 0)`.
    pub fn render_centers<F>(&self, interval: f64, mut cb: F)
    where
        F: FnMut(f64, f64, f64, f64, f64, f64),
    {
        self.render_segment_centers(
            self.h1,
            self.k1,
            self.r1,
            self.t_start1,
            self.t_end1,
            0.0,
            interval,
            self.reverse_t1,
            self.is_straight1,
            &mut cb,
        );
        self.render_segment_centers(
            self.h2,
            self.k2,
            self.r2,
            self.t_start2,
            self.t_end2,
            (self.t_end1 - self.t_start1).abs(),
            interval,
            self.reverse_t2,
            self.is_straight2,
            &mut cb,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn render_segment_centers<F>(
        &self,
        h: f64,
        k: f64,
        r: f64,
        t_start: f64,
        t_end: f64,
        raw_value_offset: f64,
        interval: f64,
        reverse_t: bool,
        is_straight: bool,
        cb: &mut F,
    ) where
        F: FnMut(f64, f64, f64, f64, f64, f64),
    {
        let count = (t_end - t_start).abs();
        let increment = if count < 0.5 || interval <= 0.0 {
            0.5
        } else {
            count / (java_round_f64(count) as f64) * interval
        };
        let mut prev: Option<Vector> = None;
        let mut i = 0.0;
        let limit = count + increment - 0.1;
        while i < limit {
            let t = (if reverse_t { -1.0 } else { 1.0 }) * i + t_start;
            let y = self.get_position_y(i + raw_value_offset);
            let center = Self::get_position_raw(h, k, r, t, y, 0.0, is_straight);
            if let Some(p) = prev {
                cb(p.x, p.y, p.z, center.x, center.y, center.z);
            }
            prev = Some(center);
            i += increment;
        }
    }

    /// Precomputes deduplicated floored block positions produced by `render(..., 1.0, 0, 0)`.
    /// Used to compute `SavedRailBase.getApproximateClosestDistance` identically to Java!
    pub fn sample_platform_floor_points(&self) -> Vec<Position> {
        let mut pts = Vec::new();
        let mut prev = [0.0f64; 3];
        let mut push_if_new = |x: f64, y: f64, z: f64| {
            if x != prev[0] || y != prev[1] || z != prev[2] {
                prev = [x, y, z];
                let p = Position::new(x.floor() as i64, y.floor() as i64, z.floor() as i64);
                if pts.last().copied() != Some(p) {
                    pts.push(p);
                }
            }
        };
        self.render_centers(1.0, |x1, y1, z1, x3, y3, z3| {
            push_if_new(x1, y1, z1);
            push_if_new(x3, y3, z3);
        });
        pts
    }
}

/// Java `Math.signum(double)` (returns 0.0 for 0.0/-0.0, unlike Rust `f64::signum` which returns +-1.0!).
#[inline]
fn java_signum(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        x
    }
}

/// Java `Math.min(double, double)` preserves NaN if either operand is NaN.
#[inline]
fn java_min_f64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b {
        a
    } else {
        b
    }
}
