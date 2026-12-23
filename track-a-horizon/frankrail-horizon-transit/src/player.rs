//! Interactive Player Controller, Exact Sub-Block AABB Voxel Physics (Walk + Slab/Stair Auto-Step
//! + Escalator Glide + Liquid Swim), 3D Amanatides-Woo DDA Block Raycast (Vanilla + All 133 Modded
//! Blocks), Live `frankrail-tsc` Train-Ride Camera Attachment, Landmark Teleports, and HDR
//! Day / Sunset / Night Atmospheric Lighting Parameters.

use crate::mtr_data::WorldData;
use crate::sim::{SimulatedCarPose, TransitSimSnapshot};
use crate::world_loader::VoxelCollisionWorld;
use glam::{DVec3, Vec3};

pub const PLAYER_HALF_W: f64 = 0.28;
pub const PLAYER_HEIGHT: f64 = 1.80;
pub const PLAYER_EYE_HEIGHT: f64 = 1.62;
pub const AUTO_STEP_HEIGHT: f64 = 0.65;
pub const BASE_FOV_DEG: f32 = 70.0;
pub const SPRINT_FOV_DEG: f32 = 78.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrainRideKey {
    pub siding_id: i64,
    pub vehicle_id: i64,
    pub car_index: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrainCameraView {
    CabDriver,
    ThirdPersonFollow,
}

impl TrainCameraView {
    pub fn next(self) -> Self {
        match self {
            Self::CabDriver => Self::ThirdPersonFollow,
            Self::ThirdPersonFollow => Self::CabDriver,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CabDriver => "CAB VIEW",
            Self::ThirdPersonFollow => "3RD PERSON",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovementMode {
    FreeFly,
    WalkCollision,
    TrainRide,
}

impl MovementMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::FreeFly => "FREE FLY",
            Self::WalkCollision => "WALK + COLLISION",
            Self::TrainRide => "TRAIN RIDE",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeOfDay {
    Day,
    Sunset,
    Night,
}

/// Complete HDR linear lighting, atmosphere, shadow, and post-process parameters for a TimeOfDay.
#[derive(Clone, Copy, Debug)]
pub struct TimeLighting {
    /// xyz = normalized directional sun/moon vector (pointing toward sky), w = sky_light_factor
    pub sun_dir: [f32; 4],
    /// xyz = linear HDR direct light color, w = shadow_strength [0..1]
    pub sun_color: [f32; 4],
    /// linear atmospheric fog RGB + alpha
    pub fog_color: [f32; 4],
    /// linear sky horizon RGB + alpha
    pub sky_horizon: [f32; 4],
    /// linear sky zenith RGB + alpha
    pub sky_zenith: [f32; 4],
    /// x = exposure, y = bloom_intensity, z = star_visibility [0..1], w = sun_disc_mode (1=sun, -1=moon)
    pub post_params: [f32; 4],
}

impl TimeOfDay {
    pub fn next(self) -> Self {
        match self {
            Self::Day => Self::Sunset,
            Self::Sunset => Self::Night,
            Self::Night => Self::Day,
        }
    }

    pub fn from_arg(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "sunset" | "dusk" => Self::Sunset,
            "night" | "midnight" => Self::Night,
            _ => Self::Day,
        }
    }

    /// Map normalized `[0.0..1.0)` server `TimeSync` time-of-day into our 3 lighting presets.
    pub fn from_normalized(tod: f32) -> Self {
        let t = tod.rem_euclid(1.0);
        if (0.12..0.64).contains(&t) {
            Self::Day
        } else if (0.64..0.84).contains(&t) {
            Self::Sunset
        } else {
            Self::Night
        }
    }

    pub fn to_normalized(self) -> f32 {
        match self {
            Self::Day => 0.25,
            Self::Sunset => 0.74,
            Self::Night => 0.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Day => "DAY",
            Self::Sunset => "SUNSET",
            Self::Night => "NIGHT",
        }
    }

    /// Authentic 1:1 Vanilla Minecraft 1.20.1 Overworld lighting & sky palette
    /// (`post_params.w = ±2.0` signals Vanilla Lightmap + Zero-ACES sRGB + 3D `clouds.png` + `sun.png`!).
    pub fn vanilla_lighting(self) -> TimeLighting {
        match self {
            Self::Day => {
                // Authentic Minecraft 1.20.1 sun & classic `#78A7FF` zenith / `#C0D8FF` horizon
                let d = Vec3::new(0.42, 0.82, 0.39).normalize();
                TimeLighting {
                    sun_dir: [d.x, d.y, d.z, 1.00],
                    sun_color: [1.0, 1.0, 1.0, 0.0],
                    fog_color: [0.534, 0.694, 1.0, 1.0],    // linear of sRGB #C0D8FF
                    sky_horizon: [0.534, 0.694, 1.0, 1.0],  // linear of sRGB #C0D8FF
                    sky_zenith: [0.191, 0.394, 1.0, 1.0],   // linear of sRGB #78A7FF
                    post_params: [1.0, 0.0, 0.0, 2.0],
                }
            }
            Self::Sunset => {
                let d = Vec3::new(0.68, 0.22, 0.70).normalize();
                TimeLighting {
                    sun_dir: [d.x, d.y, d.z, 0.56],
                    sun_color: [1.0, 0.72, 0.45, 0.0],
                    fog_color: [0.52, 0.24, 0.16, 1.0],
                    sky_horizon: [0.76, 0.28, 0.12, 1.0],
                    sky_zenith: [0.06, 0.11, 0.30, 1.0],
                    post_params: [1.0, 0.0, 0.22, 2.0],
                }
            }
            Self::Night => {
                let d = Vec3::new(0.28, 0.56, 0.78).normalize();
                TimeLighting {
                    sun_dir: [d.x, d.y, d.z, 0.20],
                    sun_color: [0.35, 0.42, 0.60, 0.0],
                    fog_color: [0.006, 0.009, 0.022, 1.0],
                    sky_horizon: [0.008, 0.012, 0.032, 1.0],
                    sky_zenith: [0.001, 0.002, 0.007, 1.0],
                    post_params: [1.0, 0.0, 1.0, -2.0],
                }
            }
        }
    }

    /// Rich physically-inspired HDR lighting preset for Day, Sunset (Golden Hour), and Night.
    pub fn hdr_lighting(self) -> TimeLighting {
        match self {
            Self::Day => {
                // Crisp mid-afternoon sun casting clear diagonal PCF shadows across canopies, viaducts & platforms
                let d = Vec3::new(0.52, 0.72, 0.46).normalize();
                TimeLighting {
                    sun_dir: [d.x, d.y, d.z, 1.00],
                    sun_color: [1.18, 1.11, 0.98, 0.86],
                    fog_color: [0.58, 0.74, 0.94, 1.0],
                    sky_horizon: [0.64, 0.80, 0.98, 1.0],
                    sky_zenith: [0.10, 0.32, 0.80, 1.0],
                    post_params: [0.96, 0.16, 0.0, 1.0],
                }
            }
            Self::Sunset => {
                // Low warm golden-hour sun positioned in view over Shuyuan North & river for dramatic long shadows + specular water!
                let d = Vec3::new(0.68, 0.20, 0.70).normalize();
                TimeLighting {
                    sun_dir: [d.x, d.y, d.z, 0.46],
                    sun_color: [1.75, 0.72, 0.26, 0.90],
                    fog_color: [0.64, 0.34, 0.24, 1.0],
                    sky_horizon: [1.05, 0.44, 0.18, 1.0],
                    sky_zenith: [0.07, 0.11, 0.34, 1.0],
                    post_params: [0.98, 0.30, 0.28, 1.0],
                }
            }
            Self::Night => {
                // Deep starlit night sky with cool silver moonlight + dramatic warm station BlockLight & glowing emissives
                let d = Vec3::new(0.28, 0.56, 0.78).normalize();
                TimeLighting {
                    sun_dir: [d.x, d.y, d.z, 0.10],
                    sun_color: [0.18, 0.26, 0.48, 0.45],
                    fog_color: [0.010, 0.018, 0.044, 1.0],
                    sky_horizon: [0.018, 0.032, 0.076, 1.0],
                    sky_zenith: [0.003, 0.007, 0.022, 1.0],
                    post_params: [1.04, 0.46, 1.0, -1.0],
                }
            }
        }
    }

    /// Legacy tuple helper returning `(sun_dir, fog_rgba, sky_horizon_rgb, sky_zenith_rgb)`.
    pub fn lighting(self) -> ([f32; 4], [f32; 4], [f32; 3], [f32; 3]) {
        let l = self.hdr_lighting();
        (
            l.sun_dir,
            l.fog_color,
            [l.sky_horizon[0], l.sky_horizon[1], l.sky_horizon[2]],
            [l.sky_zenith[0], l.sky_zenith[1], l.sky_zenith[2]],
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Landmark {
    pub name: &'static str,
    pub pos: DVec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
}

pub const PRESET_LANDMARKS: &[Landmark] = &[
    Landmark {
        name: "树园北 D3 站台 | Shuyuan North D3",
        pos: DVec3::new(186.5, 72.0, -389.5),
        yaw_deg: 0.0,
        pitch_deg: 11.0,
    },
    Landmark {
        name: "树园北鸟瞰 | Shuyuan North Overview",
        pos: DVec3::new(145.0, 108.0, -432.0),
        yaw_deg: -28.0,
        pitch_deg: 24.0,
    },
    Landmark {
        name: "树园北站厅 | Shuyuan North Concourse",
        pos: DVec3::new(186.5, 71.8, -365.0),
        yaw_deg: -38.0,
        pitch_deg: 10.0,
    },
    Landmark {
        name: "都会中心高架 | Doowei Hub Corridor",
        pos: DVec3::new(212.0, 86.0, -322.0),
        yaw_deg: 148.0,
        pitch_deg: 18.0,
    },
    Landmark {
        name: "傅铁总部 | FrankRail HQ",
        pos: DVec3::new(115.0, 74.0, -395.0),
        yaw_deg: -75.0,
        pitch_deg: 8.0,
    },
];

#[derive(Clone, Debug, Default)]
pub struct InputState {
    pub forward: bool,
    pub back: bool,
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
    pub sprint: bool,
}

#[derive(Clone, Debug)]
pub struct RaycastHit {
    pub block_pos: [i32; 3],
    pub face_normal: [i32; 3],
    pub distance: f32,
    pub block_id: String,
    pub properties: String,
    pub is_modded: bool,
}

#[derive(Clone, Debug)]
pub struct StationProximity {
    pub station_name: String,
    pub platform_name: String,
    pub distance_m: f32,
}

pub struct PlayerController {
    /// Camera eye position in world space.
    pub eye_pos: DVec3,
    pub vel: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub on_ground: bool,
    pub mode: MovementMode,
    pub time_of_day: TimeOfDay,
    pub demo_flight: bool,
    pub hud_visible: bool,
    pub landmark_idx: usize,
    /// Persistent key `(siding_id, vehicle_id, car_index)` so train riding never jumps on spawn/despawn!
    pub ride_key: Option<TrainRideKey>,
    pub train_camera: TrainCameraView,
    /// Active lift cabin ID when standing inside one of the 237 live `frankrail-tsc` lifts.
    pub active_lift_id: Option<i64>,
    /// True while automatically gliding on an `mtr:escalator_step`.
    pub on_escalator: bool,
    /// Smoothly interpolated vertical FOV (`70°` walk/cruise -> `78°` sprint).
    pub current_fov_deg: f32,
    /// Vanilla walking camera/hand bobbing phase & smooth amplitude `[0..1]`.
    pub walk_bob_phase: f32,
    pub walk_bob_amp: f32,
    /// Smooth crouch eye offset (`0.0` standing -> `-0.35` sneaking, matching Vanilla `1.27m` eye!).
    pub crouch_eye_offset: f32,
    /// Accumulated ground walk distance for authentic Vanilla footstep sound cadence (~2.15m/step).
    step_distance_accum: f32,
    pending_step_block: Option<String>,
    was_in_water: bool,
    pending_splash: bool,
    pub riding_train_speed: f32,
    pub input: InputState,
    demo_time: f64,
}

impl Default for PlayerController {
    fn default() -> Self {
        let lm = PRESET_LANDMARKS[0];
        Self {
            eye_pos: lm.pos,
            vel: Vec3::ZERO,
            yaw_deg: lm.yaw_deg,
            pitch_deg: lm.pitch_deg,
            on_ground: false,
            mode: MovementMode::FreeFly,
            time_of_day: TimeOfDay::Day,
            demo_flight: false,
            hud_visible: true,
            landmark_idx: 0,
            ride_key: None,
            train_camera: TrainCameraView::CabDriver,
            active_lift_id: None,
            on_escalator: false,
            current_fov_deg: BASE_FOV_DEG,
            walk_bob_phase: 0.0,
            walk_bob_amp: 0.0,
            crouch_eye_offset: 0.0,
            step_distance_accum: 0.0,
            pending_step_block: None,
            was_in_water: false,
            pending_splash: false,
            riding_train_speed: 0.0,
            input: InputState::default(),
            demo_time: 0.0,
        }
    }
}

impl PlayerController {
    /// Camera eye position with authentic Vanilla sneak crouch & subtle walking view-bobbing applied.
    pub fn render_eye_pos(&self) -> DVec3 {
        if self.mode != MovementMode::WalkCollision || self.demo_flight {
            return self.eye_pos;
        }
        let bob_y = (self.walk_bob_phase * 2.0).sin().abs() * 0.045 * self.walk_bob_amp;
        let bob_side = self.walk_bob_phase.sin() * 0.028 * self.walk_bob_amp;
        let right = self.right_vec();
        DVec3::new(
            self.eye_pos.x + (right.x * bob_side) as f64,
            self.eye_pos.y + (self.crouch_eye_offset + bob_y) as f64,
            self.eye_pos.z + (right.z * bob_side) as f64,
        )
    }

    pub fn take_step_sound_block(&mut self) -> Option<String> {
        self.pending_step_block.take()
    }

    pub fn take_water_splash(&mut self) -> bool {
        std::mem::take(&mut self.pending_splash)
    }
    pub fn forward_vec(&self) -> Vec3 {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.to_radians();
        Vec3::new(
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        )
        .normalize()
    }

    pub fn horizontal_forward(&self) -> Vec3 {
        let yaw = self.yaw_deg.to_radians();
        Vec3::new(-yaw.sin(), 0.0, yaw.cos()).normalize()
    }

    pub fn right_vec(&self) -> Vec3 {
        self.horizontal_forward().cross(Vec3::Y).normalize()
    }

    pub fn add_mouse_look(&mut self, dx: f64, dy: f64) {
        let sens = 0.14f32;
        self.yaw_deg = (self.yaw_deg + (dx as f32) * sens).rem_euclid(360.0);
        self.pitch_deg = (self.pitch_deg + (dy as f32) * sens).clamp(-89.0, 89.0);
    }

    pub fn toggle_fly_walk(&mut self) {
        self.demo_flight = false;
        self.ride_key = None;
        self.active_lift_id = None;
        self.on_escalator = false;
        self.mode = match self.mode {
            MovementMode::WalkCollision => MovementMode::FreeFly,
            MovementMode::FreeFly | MovementMode::TrainRide => MovementMode::WalkCollision,
        };
        self.vel = Vec3::ZERO;
    }

    pub fn find_riding_car<'a>(&self, sim: &'a TransitSimSnapshot) -> Option<&'a SimulatedCarPose> {
        let key = self.ride_key?;
        sim.cars
            .iter()
            .find(|c| {
                c.siding_id == key.siding_id
                    && c.sim_vehicle_id == key.vehicle_id
                    && c.car_index == key.car_index
            })
            .or_else(|| {
                sim.cars
                    .iter()
                    .find(|c| c.siding_id == key.siding_id && c.sim_vehicle_id == key.vehicle_id)
            })
    }

    pub fn toggle_train_camera(&mut self) {
        if self.mode == MovementMode::TrainRide {
            self.train_camera = self.train_camera.next();
        }
    }

    pub fn toggle_train_ride(&mut self, sim: &TransitSimSnapshot) {
        self.demo_flight = false;
        self.active_lift_id = None;
        self.on_escalator = false;
        if self.mode == MovementMode::TrainRide {
            self.mode = MovementMode::FreeFly;
            self.ride_key = None;
            self.vel = Vec3::ZERO;
            return;
        }
        if sim.cars.is_empty() {
            return;
        }
        let p = self.eye_pos.as_vec3();
        let best = sim
            .cars
            .iter()
            .filter(|c| c.is_cab)
            .min_by(|a, b| {
                a.pos
                    .distance_squared(p)
                    .total_cmp(&b.pos.distance_squared(p))
            })
            .or_else(|| {
                sim.cars.iter().min_by(|a, b| {
                    a.pos
                        .distance_squared(p)
                        .total_cmp(&b.pos.distance_squared(p))
                })
            });
        if let Some(car) = best {
            self.ride_key = Some(TrainRideKey {
                siding_id: car.siding_id,
                vehicle_id: car.sim_vehicle_id,
                car_index: car.car_index,
            });
            self.mode = MovementMode::TrainRide;
            self.yaw_deg = (-car.yaw.to_degrees()).rem_euclid(360.0);
            self.pitch_deg = if self.train_camera == TrainCameraView::ThirdPersonFollow {
                14.0
            } else {
                4.0
            };
        }
    }

    pub fn cycle_train(&mut self, delta: isize, sim: &TransitSimSnapshot) {
        if sim.cars.is_empty() {
            return;
        }
        let mut cabs: Vec<&SimulatedCarPose> = sim.cars.iter().filter(|c| c.is_cab).collect();
        if cabs.is_empty() {
            cabs = sim.cars.iter().collect();
        }
        cabs.sort_by_key(|c| (c.siding_id, c.sim_vehicle_id, c.car_index));
        let cur_pos = self
            .ride_key
            .and_then(|rk| {
                cabs.iter().position(|c| {
                    c.siding_id == rk.siding_id
                        && c.sim_vehicle_id == rk.vehicle_id
                        && c.car_index == rk.car_index
                })
            })
            .unwrap_or(0) as isize;
        let next_pos = (cur_pos + delta).rem_euclid(cabs.len() as isize) as usize;
        let car = cabs[next_pos];
        self.ride_key = Some(TrainRideKey {
            siding_id: car.siding_id,
            vehicle_id: car.sim_vehicle_id,
            car_index: car.car_index,
        });
        self.mode = MovementMode::TrainRide;
        self.yaw_deg = (-car.yaw.to_degrees()).rem_euclid(360.0);
        self.pitch_deg = if self.train_camera == TrainCameraView::ThirdPersonFollow {
            14.0
        } else {
            4.0
        };
    }

    pub fn teleport_to(&mut self, pos: DVec3, yaw_deg: Option<f32>, pitch_deg: Option<f32>) {
        self.demo_flight = false;
        self.ride_key = None;
        self.active_lift_id = None;
        self.on_escalator = false;
        self.eye_pos = pos;
        if let Some(y) = yaw_deg {
            self.yaw_deg = y;
        }
        if let Some(p) = pitch_deg {
            self.pitch_deg = p;
        }
        self.vel = Vec3::ZERO;
        if self.mode == MovementMode::TrainRide {
            self.mode = MovementMode::FreeFly;
        }
    }

    pub fn teleport_next_landmark(&mut self) {
        self.landmark_idx = (self.landmark_idx + 1) % PRESET_LANDMARKS.len();
        let lm = PRESET_LANDMARKS[self.landmark_idx];
        self.teleport_to(lm.pos, Some(lm.yaw_deg), Some(lm.pitch_deg));
    }

    pub fn cycle_time_of_day(&mut self) {
        self.time_of_day = self.time_of_day.next();
    }

    pub fn toggle_demo_flight(&mut self) {
        self.demo_flight = !self.demo_flight;
        if self.demo_flight {
            self.mode = MovementMode::FreeFly;
            self.ride_key = None;
            self.active_lift_id = None;
            self.on_escalator = false;
        }
    }

    /// Advance player physics / fly camera / train-ride attachment / escalator & lift riding by `dt` seconds.
    pub fn step(
        &mut self,
        dt: f32,
        collision: &VoxelCollisionWorld,
        sim: &TransitSimSnapshot,
    ) {
        let dt = dt.clamp(0.0005, 0.05);

        // Smooth sprint FOV boost (70° -> 78°)
        let is_moving =
            self.input.forward || self.input.back || self.input.left || self.input.right;
        let target_fov = if !self.demo_flight
            && self.mode != MovementMode::TrainRide
            && self.input.sprint
            && is_moving
        {
            SPRINT_FOV_DEG
        } else {
            BASE_FOV_DEG
        };
        let fov_alpha = 1.0 - (-10.0 * dt).exp();
        self.current_fov_deg += (target_fov - self.current_fov_deg) * fov_alpha;

        if self.demo_flight {
            self.demo_time += dt as f64;
            let frac = (self.demo_time * 0.14) % 2.0;
            let u = if frac <= 1.0 { frac } else { 2.0 - frac };
            self.eye_pos = DVec3::new(186.5, 72.0, -389.5 + 42.0 * u);
            self.yaw_deg = 0.0;
            self.pitch_deg = 11.0;
            return;
        }

        match self.mode {
            MovementMode::TrainRide => {
                self.active_lift_id = None;
                self.on_escalator = false;
                if let Some(car) = self.find_riding_car(sim) {
                    self.riding_train_speed = car.speed_mps;
                    let car_fwd = Vec3::new(car.yaw.sin(), 0.0, car.yaw.cos()).normalize_or_zero();
                    let target = match self.train_camera {
                        TrainCameraView::CabDriver => {
                            // Eye sits cleanly inside the front driver cab looking down the track!
                            let cab_off = car_fwd * (car.length * 0.34).min(6.5);
                            DVec3::new(
                                (car.pos.x + cab_off.x) as f64,
                                (car.pos.y + 2.35) as f64,
                                (car.pos.z + cab_off.z) as f64,
                            )
                        }
                        TrainCameraView::ThirdPersonFollow => {
                            // Elevated 3rd-person chase camera using player's yaw/pitch look vector!
                            let look_dir = self.forward_vec();
                            let follow_dist = (car.length * 0.5 + 8.5) as f64;
                            let pivot = DVec3::new(
                                car.pos.x as f64,
                                car.pos.y as f64 + 3.2,
                                car.pos.z as f64,
                            );
                            pivot - look_dir.as_dvec3() * follow_dist
                        }
                    };
                    if self.eye_pos.distance(target) > 25.0 {
                        self.eye_pos = target;
                    } else {
                        let alpha = (1.0 - (-18.0 * dt).exp()) as f64;
                        self.eye_pos = self.eye_pos.lerp(target, alpha);
                    }
                } else {
                    // Riding train despawned cleanly -> detach instead of jumping to index 0!
                    self.mode = MovementMode::FreeFly;
                    self.ride_key = None;
                    self.vel = Vec3::ZERO;
                }
            }
            MovementMode::FreeFly => {
                self.active_lift_id = None;
                self.on_escalator = false;
                self.riding_train_speed = 0.0;
                self.walk_bob_amp *= (1.0 - 10.0 * dt).max(0.0);
                self.crouch_eye_offset *= (1.0 - 12.0 * dt).max(0.0);
                let mut move_dir = Vec3::ZERO;
                let fwd = self.horizontal_forward();
                let right = self.right_vec();
                if self.input.forward {
                    move_dir += fwd;
                }
                if self.input.back {
                    move_dir -= fwd;
                }
                if self.input.right {
                    move_dir += right;
                }
                if self.input.left {
                    move_dir -= right;
                }
                if self.input.up {
                    move_dir.y += 1.0;
                }
                if self.input.down {
                    move_dir.y -= 1.0;
                }
                let speed = if self.input.sprint { 36.0 } else { 14.0 };
                if move_dir.length_squared() > 1e-6 {
                    let delta = move_dir.normalize() * speed * dt;
                    self.eye_pos += delta.as_dvec3();
                }
            }
            MovementMode::WalkCollision => {
                let mut feet = DVec3::new(
                    self.eye_pos.x,
                    self.eye_pos.y - PLAYER_EYE_HEIGHT,
                    self.eye_pos.z,
                );
                let in_water = collision.is_point_underwater(feet.x, feet.y + 0.4, feet.z);
                let fx_i = feet.x.floor() as i32;
                let fy_i = feet.y.floor() as i32;
                let fz_i = feet.z.floor() as i32;
                let feet_block = collision.get_block(fx_i, fy_i, fz_i);
                let below_block = collision.get_block(fx_i, (feet.y - 0.15).floor() as i32, fz_i);
                let on_climbable = feet_block.as_ref().is_some_and(|b| b.is_climbable);

                let mut wish = Vec3::ZERO;
                let fwd = self.horizontal_forward();
                let right = self.right_vec();
                if self.input.forward {
                    wish += fwd;
                }
                if self.input.back {
                    wish -= fwd;
                }
                if self.input.right {
                    wish += right;
                }
                if self.input.left {
                    wish -= right;
                }
                self.riding_train_speed = 0.0;
                let prev_feet = feet;
                let walk_speed = if in_water {
                    2.8
                } else if self.input.down {
                    1.30 // Exact Vanilla Minecraft 1.20.1 sneaking speed!
                } else if self.input.sprint {
                    5.612 // Exact Vanilla Minecraft 1.20.1 sprinting speed!
                } else {
                    4.317 // Exact Vanilla Minecraft 1.20.1 walking speed!
                };
                if in_water && !self.was_in_water {
                    self.pending_splash = true;
                }
                self.was_in_water = in_water;
                if wish.length_squared() > 1e-6 {
                    let w = wish.normalize() * walk_speed;
                    self.vel.x = w.x;
                    self.vel.z = w.z;
                } else {
                    self.vel.x *= (1.0 - 12.0 * dt).max(0.0);
                    self.vel.z *= (1.0 - 12.0 * dt).max(0.0);
                }

                // 1. Automatic MTR Escalator Riding (glides smoothly up or down `mtr:escalator_step` flights!)
                self.on_escalator = false;
                let esc_hit = {
                    let y_hi = fy_i;
                    let y_lo = (feet.y - 0.15).floor() as i32;
                    let p_min_x = (feet.x - PLAYER_HALF_W).floor() as i32;
                    let p_max_x = (feet.x + PLAYER_HALF_W - 1e-6).floor() as i32;
                    let p_min_z = (feet.z - PLAYER_HALF_W).floor() as i32;
                    let p_max_z = (feet.z + PLAYER_HALF_W - 1e-6).floor() as i32;
                    let mut found = feet_block
                        .as_ref()
                        .filter(|b| b.is_escalator)
                        .map(|b| (fx_i, fy_i, fz_i, b.facing, b.escalator_dir_up))
                        .or_else(|| {
                            below_block
                                .as_ref()
                                .filter(|b| b.is_escalator)
                                .map(|b| (fx_i, y_lo, fz_i, b.facing, b.escalator_dir_up))
                        });
                    if found.is_none() {
                        'esc_scan: for wy in [y_hi, y_lo] {
                            for wz in p_min_z..=p_max_z {
                                for wx in p_min_x..=p_max_x {
                                    if let Some(b) = collision.get_block(wx, wy, wz)
                                        && b.is_escalator
                                    {
                                        found = Some((wx, wy, wz, b.facing, b.escalator_dir_up));
                                        break 'esc_scan;
                                    }
                                }
                            }
                        }
                    }
                    found
                };
                let mut escalator_y_glide = 0.0f64;
                if let Some((ex, ey, ez, esc_facing, esc_dir_up)) = esc_hit
                    && self.on_ground
                {
                    let off = esc_facing.offset();
                    let dir_up = esc_dir_up.unwrap_or(true);
                    // Probe neighbor step heights along `facing` to determine uphill direction accurately
                    let fwd_up = collision
                        .get_block(ex + off[0], ey + 1, ez + off[2])
                        .is_some_and(|n| n.is_escalator);
                    let back_up = collision
                        .get_block(ex - off[0], ey + 1, ez - off[2])
                        .is_some_and(|n| n.is_escalator);
                    let fwd_dn = collision
                        .get_block(ex + off[0], ey - 1, ez + off[2])
                        .is_some_and(|n| n.is_escalator);
                    let back_dn = collision
                        .get_block(ex - off[0], ey - 1, ez - off[2])
                        .is_some_and(|n| n.is_escalator);

                    let uphill_sign = if fwd_up || back_dn {
                        1.0f32
                    } else if back_up || fwd_dn {
                        -1.0f32
                    } else {
                        1.0f32
                    };
                    let move_sign = if dir_up { uphill_sign } else { -uphill_sign };
                    let esc_speed = 2.25f32;
                    self.vel.x += off[0] as f32 * move_sign * esc_speed;
                    self.vel.z += off[2] as f32 * move_sign * esc_speed;
                    let has_next_slope = if dir_up {
                        (uphill_sign > 0.0 && fwd_up) || (uphill_sign < 0.0 && back_up)
                    } else {
                        (uphill_sign > 0.0 && back_dn) || (uphill_sign < 0.0 && fwd_dn)
                    };
                    if has_next_slope {
                        escalator_y_glide = if dir_up {
                            (esc_speed * dt) as f64
                        } else {
                            -(esc_speed * dt) as f64
                        };
                    }
                    self.on_escalator = true;
                }

                // 2. Automatic Lift Cabin Detection (237 live `frankrail-tsc` lift cabins!)
                let mut inside_lift: Option<(i64, f64)> = None;
                for lift in &sim.lifts {
                    let half_x = (lift.size.x as f64 * 0.5).max(0.9) - 0.12;
                    let half_z = (lift.size.z as f64 * 0.5).max(0.9) - 0.12;
                    let floor_y = lift.pos.y as f64 + 0.08;
                    let in_xz = (feet.x - lift.pos.x as f64).abs() <= half_x
                        && (feet.z - lift.pos.z as f64).abs() <= half_z;
                    let y_margin_lo = if self.active_lift_id == Some(lift.lift_id) {
                        1.35
                    } else {
                        0.65
                    };
                    let y_margin_hi = if self.active_lift_id == Some(lift.lift_id) {
                        1.65
                    } else {
                        1.25
                    };
                    if in_xz && feet.y >= floor_y - y_margin_lo && feet.y <= floor_y + y_margin_hi {
                        inside_lift = Some((lift.lift_id, floor_y));
                        break;
                    }
                }
                self.active_lift_id = inside_lift.map(|(id, _)| id);

                if let Some((_, lift_floor_y)) = inside_lift {
                    // Carry player smoothly with the lift cabin floor while allowing free walking inside/out!
                    if self.input.up && self.on_ground {
                        self.vel.y = 7.8;
                        self.on_ground = false;
                    } else if self.vel.y <= 0.0 || feet.y <= lift_floor_y + 0.35 {
                        feet.y = lift_floor_y;
                        self.vel.y = 0.0;
                        self.on_ground = true;
                    } else {
                        self.vel.y = (self.vel.y - 24.0 * dt).max(-20.0);
                    }
                } else if in_water {
                    if self.input.up {
                        self.vel.y = 3.2;
                    } else if self.input.down {
                        self.vel.y = -3.0;
                    } else {
                        self.vel.y = (self.vel.y - 5.5 * dt).max(-3.0);
                    }
                } else if on_climbable {
                    if self.input.up || self.input.forward {
                        self.vel.y = 3.6;
                    } else if self.input.down {
                        self.vel.y = -3.0;
                    } else {
                        self.vel.y = 0.0;
                    }
                } else if self.on_escalator {
                    if self.input.up && self.on_ground {
                        self.vel.y = 8.4;
                        self.on_ground = false;
                        self.on_escalator = false;
                    } else {
                        self.vel.y = 0.0;
                    }
                } else {
                    if self.input.up && self.on_ground {
                        self.vel.y = 8.4;
                        self.on_ground = false;
                    }
                    self.vel.y = (self.vel.y - 24.0 * dt).max(-40.0);
                }

                // Resolve horizontal X with sub-block auto-step (0.65m normal, 1.05m on 45° escalators)
                // + Authentic Vanilla Sneak Edge-Cling (Shift prevents walking off high edges!)
                let sneaking_on_ground = self.input.down && self.on_ground && !in_water && !self.on_escalator;
                let step_limit = if self.on_escalator { 1.05 } else { AUTO_STEP_HEIGHT };
                let dx = (self.vel.x * dt) as f64;
                if dx.abs() > 1e-7 {
                    let try_x = DVec3::new(feet.x + dx, feet.y + escalator_y_glide.max(0.0), feet.z);
                    let edge_drop = sneaking_on_ground && !aabb_collides(collision, DVec3::new(try_x.x, feet.y - 0.65, try_x.z));
                    if edge_drop {
                        self.vel.x = 0.0;
                    } else if !aabb_collides(collision, try_x) {
                        feet.x = try_x.x;
                        if escalator_y_glide > 0.0 {
                            feet.y = try_x.y;
                        }
                    } else if let Some(step_y) = try_auto_step_limit(
                        collision,
                        DVec3::new(feet.x + dx, feet.y, feet.z),
                        step_limit,
                    ) {
                        feet.x += dx;
                        feet.y = step_y;
                        self.on_ground = true;
                    } else {
                        self.vel.x = 0.0;
                    }
                }

                // Resolve horizontal Z with sub-block auto-step + Vanilla Sneak Edge-Cling
                let dz = (self.vel.z * dt) as f64;
                if dz.abs() > 1e-7 {
                    let try_z = DVec3::new(feet.x, feet.y + escalator_y_glide.max(0.0), feet.z + dz);
                    let edge_drop = sneaking_on_ground && !aabb_collides(collision, DVec3::new(try_z.x, feet.y - 0.65, try_z.z));
                    if edge_drop {
                        self.vel.z = 0.0;
                    } else if !aabb_collides(collision, try_z) {
                        feet.z = try_z.z;
                        if escalator_y_glide > 0.0 {
                            feet.y = try_z.y;
                        }
                    } else if let Some(step_y) = try_auto_step_limit(
                        collision,
                        DVec3::new(feet.x, feet.y, feet.z + dz),
                        step_limit,
                    ) {
                        feet.z += dz;
                        feet.y = step_y;
                        self.on_ground = true;
                    } else {
                        self.vel.z = 0.0;
                    }
                }

                // Resolve vertical Y (lift floor acts as dynamic moving solid support!)
                let dy = (self.vel.y * dt) as f64 + if escalator_y_glide < 0.0 { escalator_y_glide } else { 0.0 };
                if let Some((_, lift_floor_y)) = inside_lift {
                    if dy > 0.0 {
                        let try_y = DVec3::new(feet.x, feet.y + dy, feet.z);
                        if !aabb_collides(collision, try_y) {
                            feet.y = try_y.y.max(lift_floor_y);
                        } else {
                            self.vel.y = 0.0;
                        }
                    } else {
                        feet.y = lift_floor_y;
                        self.on_ground = true;
                        self.vel.y = 0.0;
                    }
                } else if self.on_escalator && dy.abs() < 1e-7 {
                    // Stay smoothly glued to the escalator flight without falling off between steps.
                    self.on_ground = true;
                } else {
                    let try_y = DVec3::new(feet.x, feet.y + dy, feet.z);
                    if !aabb_collides(collision, try_y) {
                        feet.y = try_y.y;
                        self.on_ground = self.on_escalator && escalator_y_glide != 0.0;
                    } else {
                        if dy < 0.0 {
                            let sup = highest_support_y(collision, feet, try_y.y);
                            feet.y = sup;
                            self.on_ground = true;
                        }
                        self.vel.y = 0.0;
                    }
                }

                if feet.y < (collision.y_min as f64) {
                    feet.y = collision.y_min as f64;
                    self.vel.y = 0.0;
                    self.on_ground = true;
                }

                // Smooth Vanilla sneak crouch eye offset (1.62m -> 1.27m) + walking view-bobbing & footstep trigger!
                let target_crouch = if self.input.down && !in_water { -0.35f32 } else { 0.0f32 };
                self.crouch_eye_offset += (target_crouch - self.crouch_eye_offset) * (1.0 - (-16.0 * dt).exp());
                let horiz_dist = ((feet.x - prev_feet.x).hypot(feet.z - prev_feet.z)) as f32;
                let target_bob = if self.on_ground && !self.on_escalator && horiz_dist > 0.001 {
                    (horiz_dist / (dt * 4.5)).clamp(0.0, 1.2)
                } else {
                    0.0
                };
                self.walk_bob_amp += (target_bob - self.walk_bob_amp) * (1.0 - (-10.0 * dt).exp());
                if self.on_ground && !self.on_escalator && horiz_dist > 0.0005 {
                    self.walk_bob_phase = (self.walk_bob_phase + horiz_dist * 2.1) % std::f32::consts::TAU;
                    self.step_distance_accum += horiz_dist;
                    if self.step_distance_accum >= 2.15 {
                        self.step_distance_accum = 0.0;
                        let sb = collision
                            .get_block(
                                feet.x.floor() as i32,
                                (feet.y - 0.15).floor() as i32,
                                feet.z.floor() as i32,
                            )
                            .map(|b| b.name.clone())
                            .unwrap_or_else(|| "minecraft:stone".into());
                        self.pending_step_block = Some(sb);
                    }
                }

                self.eye_pos = DVec3::new(feet.x, feet.y + PLAYER_EYE_HEIGHT, feet.z);
            }
        }
    }
}

/// True if placing a full block at `(bx, by, bz)` would intersect the player's body AABB.
pub fn player_intersects_block(eye_pos: DVec3, bx: i32, by: i32, bz: i32) -> bool {
    let feet_y = eye_pos.y - PLAYER_EYE_HEIGHT;
    let p_min_x = eye_pos.x - PLAYER_HALF_W;
    let p_max_x = eye_pos.x + PLAYER_HALF_W;
    let p_min_y = feet_y;
    let p_max_y = feet_y + PLAYER_HEIGHT;
    let p_min_z = eye_pos.z - PLAYER_HALF_W;
    let p_max_z = eye_pos.z + PLAYER_HALF_W;

    p_min_x < (bx as f64 + 1.0) - 1e-4
        && p_max_x > (bx as f64) + 1e-4
        && p_min_y < (by as f64 + 1.0) - 1e-4
        && p_max_y > (by as f64) + 1e-4
        && p_min_z < (bz as f64 + 1.0) - 1e-4
        && p_max_z > (bz as f64) + 1e-4
}

/// Convert player `yaw_deg` (where `0°` = +Z south, `90°` = -X west, `180°` = -Z north, `270°` = +X east)
/// into the cardinal Minecraft `facing` string.
pub fn cardinal_facing_from_yaw(yaw_deg: f32) -> &'static str {
    let y = yaw_deg.rem_euclid(360.0);
    if !(45.0..315.0).contains(&y) {
        "south"
    } else if y < 135.0 {
        "west"
    } else if y < 225.0 {
        "north"
    } else {
        "east"
    }
}

/// Compute exact world-space AABB `[min_x, min_y, min_z, max_x, max_y, max_z]` for a targeted block
/// using its real sub-block `BakedBlockModel::collision_boxes` (falling back to unit cube for signs/non-solid).
pub fn target_block_world_aabb(world: &VoxelCollisionWorld, pos: [i32; 3]) -> [f32; 6] {
    let bx = pos[0] as f32;
    let by = pos[1] as f32;
    let bz = pos[2] as f32;
    if let Some(entry) = world.get_block(pos[0], pos[1], pos[2])
        && !entry.collision_boxes.is_empty()
    {
        let mut mn = [f32::INFINITY; 3];
        let mut mx = [f32::NEG_INFINITY; 3];
        for b in &entry.collision_boxes {
            mn[0] = mn[0].min(b[0]);
            mn[1] = mn[1].min(b[1]);
            mn[2] = mn[2].min(b[2]);
            mx[0] = mx[0].max(b[3]);
            mx[1] = mx[1].max(b[4]);
            mx[2] = mx[2].max(b[5]);
        }
        return [
            bx + mn[0],
            by + mn[1],
            bz + mn[2],
            bx + mx[0],
            by + mx[1],
            bz + mx[2],
        ];
    }
    [bx, by, bz, bx + 1.0, by + 1.0, bz + 1.0]
}

/// Test whether the player AABB centered horizontally at `feet` intersects any exact sub-block
/// collision AABB in `world` (`BakedBlockModel::collision_boxes`).
pub fn aabb_collides(world: &VoxelCollisionWorld, feet: DVec3) -> bool {
    let p_min_x = feet.x - PLAYER_HALF_W;
    let p_max_x = feet.x + PLAYER_HALF_W;
    let p_min_y = feet.y;
    let p_max_y = feet.y + PLAYER_HEIGHT;
    let p_min_z = feet.z - PLAYER_HALF_W;
    let p_max_z = feet.z + PLAYER_HALF_W;

    let min_x = p_min_x.floor() as i32;
    let max_x = (p_max_x - 1e-6).floor() as i32;
    let min_z = p_min_z.floor() as i32;
    let max_z = (p_max_z - 1e-6).floor() as i32;
    let min_y = p_min_y.floor() as i32;
    let max_y = (p_max_y - 1e-6).floor() as i32;

    for wy in min_y..=max_y {
        for wz in min_z..=max_z {
            for wx in min_x..=max_x {
                let Some(entry) = world.get_block(wx, wy, wz) else {
                    continue;
                };
                if entry.collision_boxes.is_empty() {
                    continue;
                }
                for cb in &entry.collision_boxes {
                    let bx0 = wx as f64 + cb[0] as f64;
                    let by0 = wy as f64 + cb[1] as f64;
                    let bz0 = wz as f64 + cb[2] as f64;
                    let bx1 = wx as f64 + cb[3] as f64;
                    let by1 = wy as f64 + cb[4] as f64;
                    let bz1 = wz as f64 + cb[5] as f64;
                    if p_min_x < bx1 - 1e-5
                        && p_max_x > bx0 + 1e-5
                        && p_min_y < by1 - 1e-5
                        && p_max_y > by0 + 1e-5
                        && p_min_z < bz1 - 1e-5
                        && p_max_z > bz0 + 1e-5
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn try_auto_step_limit(
    world: &VoxelCollisionWorld,
    target_feet: DVec3,
    max_step_h: f64,
) -> Option<f64> {
    let steps: &[i32] = if max_step_h > AUTO_STEP_HEIGHT + 0.05 {
        &[26, 51, 60, 65, 85, 105]
    } else {
        &[26, 51, 60, 65]
    };
    for &step_cm in steps {
        let h = (step_cm as f64) * 0.01;
        if h > max_step_h + 1e-4 {
            break;
        }
        let cand_y = target_feet.y + h;
        let cand = DVec3::new(target_feet.x, cand_y, target_feet.z);
        if !aabb_collides(world, cand) {
            return Some(highest_support_y(world, cand, target_feet.y));
        }
    }
    None
}

fn highest_support_y(world: &VoxelCollisionWorld, feet: DVec3, min_y_f: f64) -> f64 {
    let p_min_x = feet.x - PLAYER_HALF_W;
    let p_max_x = feet.x + PLAYER_HALF_W;
    let p_min_z = feet.z - PLAYER_HALF_W;
    let p_max_z = feet.z + PLAYER_HALF_W;

    let min_x = p_min_x.floor() as i32;
    let max_x = (p_max_x - 1e-6).floor() as i32;
    let min_z = p_min_z.floor() as i32;
    let max_z = (p_max_z - 1e-6).floor() as i32;
    let y0 = min_y_f.floor() as i32;
    let y1 = feet.y.ceil() as i32;
    let mut best = min_y_f;
    for wy in y0..=y1 {
        for wz in min_z..=max_z {
            for wx in min_x..=max_x {
                let Some(entry) = world.get_block(wx, wy, wz) else {
                    continue;
                };
                for cb in &entry.collision_boxes {
                    let bx0 = wx as f64 + cb[0] as f64;
                    let bz0 = wz as f64 + cb[2] as f64;
                    let bx1 = wx as f64 + cb[3] as f64;
                    let bz1 = wz as f64 + cb[5] as f64;
                    if p_min_x < bx1 - 1e-5
                        && p_max_x > bx0 + 1e-5
                        && p_min_z < bz1 - 1e-5
                        && p_max_z > bz0 + 1e-5
                    {
                        let top = wy as f64 + cb[4] as f64;
                        if top <= feet.y + AUTO_STEP_HEIGHT + 0.05 && top > best {
                            best = top;
                        }
                    }
                }
            }
        }
    }
    best
}

/// Exact 3D Amanatides-Woo voxel DDA raycast across both vanilla & all 133 registered modded blocks!
pub fn raycast_voxel(
    world: &VoxelCollisionWorld,
    origin: DVec3,
    dir: Vec3,
    max_dist: f32,
) -> Option<RaycastHit> {
    let d = dir.normalize_or_zero();
    if d.length_squared() < 1e-6 {
        return None;
    }
    let mut x = origin.x.floor() as i32;
    let mut y = origin.y.floor() as i32;
    let mut z = origin.z.floor() as i32;

    let step_x = if d.x > 0.0 { 1 } else if d.x < 0.0 { -1 } else { 0 };
    let step_y = if d.y > 0.0 { 1 } else if d.y < 0.0 { -1 } else { 0 };
    let step_z = if d.z > 0.0 { 1 } else if d.z < 0.0 { -1 } else { 0 };

    let t_delta_x = if step_x != 0 { (1.0 / d.x as f64).abs() } else { f64::INFINITY };
    let t_delta_y = if step_y != 0 { (1.0 / d.y as f64).abs() } else { f64::INFINITY };
    let t_delta_z = if step_z != 0 { (1.0 / d.z as f64).abs() } else { f64::INFINITY };

    let mut t_max_x = if step_x > 0 {
        ((x as f64 + 1.0) - origin.x) * t_delta_x
    } else if step_x < 0 {
        (origin.x - x as f64) * t_delta_x
    } else {
        f64::INFINITY
    };
    let mut t_max_y = if step_y > 0 {
        ((y as f64 + 1.0) - origin.y) * t_delta_y
    } else if step_y < 0 {
        (origin.y - y as f64) * t_delta_y
    } else {
        f64::INFINITY
    };
    let mut t_max_z = if step_z > 0 {
        ((z as f64 + 1.0) - origin.z) * t_delta_z
    } else if step_z < 0 {
        (origin.z - z as f64) * t_delta_z
    } else {
        f64::INFINITY
    };

    let mut t = 0.0f64;
    let mut normal = [0i32; 3];
    let max_d = max_dist as f64;

    for _ in 0..512 {
        if t > max_d {
            break;
        }
        if t > 0.01
            && let Some(entry) = world.get_block(x, y, z)
            && entry.is_raycastable
        {
            return Some(RaycastHit {
                block_pos: [x, y, z],
                face_normal: normal,
                distance: t as f32,
                block_id: entry.name,
                properties: entry.properties,
                is_modded: entry.is_modded,
            });
        }
        if t_max_x < t_max_y {
            if t_max_x < t_max_z {
                t = t_max_x;
                x += step_x;
                t_max_x += t_delta_x;
                normal = [-step_x, 0, 0];
            } else {
                t = t_max_z;
                z += step_z;
                t_max_z += t_delta_z;
                normal = [0, 0, -step_z];
            }
        } else if t_max_y < t_max_z {
            t = t_max_y;
            y += step_y;
            t_max_y += t_delta_y;
            normal = [0, -step_y, 0];
        } else {
            t = t_max_z;
            z += step_z;
            t_max_z += t_delta_z;
            normal = [0, 0, -step_z];
        }
    }
    None
}

fn clean_bilingual_name(raw: &str) -> String {
    let main = raw.split("||").next().unwrap_or(raw);
    let parts: Vec<&str> = main
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(2)
        .collect();
    if parts.is_empty() {
        raw.trim().to_string()
    } else {
        parts.join(" | ")
    }
}

/// Find the closest real `frankrail-tsc` station & platform to `pos`.
pub fn nearest_station_and_platform(world: &WorldData, pos: DVec3) -> Option<StationProximity> {
    let mut best: Option<(f64, usize)> = None;
    for (pi, p) in world.platforms.iter().enumerate() {
        if p.name.is_empty() || p.station_idx.is_none() {
            continue;
        }
        let mid = p.mid_position();
        let dx = mid.x as f64 - pos.x;
        let dy = mid.y as f64 - pos.y;
        let dz = mid.z as f64 - pos.z;
        let d2 = dx * dx + dy * dy * 0.25 + dz * dz;
        if best.is_none_or(|(bd, _)| d2 < bd) {
            best = Some((d2, pi));
        }
    }
    let (d2, pi) = best?;
    let p = &world.platforms[pi];
    let st_name = p
        .station_idx
        .map(|si| clean_bilingual_name(&world.stations[si].name))
        .unwrap_or_else(|| "Station".into());
    Some(StationProximity {
        station_name: st_name,
        platform_name: p.name.clone(),
        distance_m: d2.sqrt() as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mtr_data::load_mtr_overworld;
    use crate::sim::TransitServerSim;
    use crate::world_loader::load_chunks_box_sync;
    use frankrail_block_models::{AtlasConfig, BlockModelEngine};
    use std::path::PathBuf;

    #[test]
    fn sub_block_collision_dda_raycast_and_train_ride_work_on_real_jcmbench() {
        let save = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench");
        if !save.join("region").is_dir() {
            return;
        }

        let engine = BlockModelEngine::load_default(AtlasConfig::compact_2048());
        let (meshes, coll, _) = load_chunks_box_sync(&save, &engine, 10, 12, -26, -23, 56, 88);
        assert!(!meshes.is_empty());

        // 1. Verify DDA raycast finds a real `mtr:*` modded block!
        let door = meshes
            .iter()
            .flat_map(|m| m.dynamic_doors.iter())
            .next()
            .expect("Shuyuan North must contain real mtr:* doors");
        let target_center = DVec3::new(
            door.block_pos[0] as f64 + 0.5,
            door.block_pos[1] as f64 + 0.5,
            door.block_pos[2] as f64 + 0.5,
        );
        let mut hit_modded = None;
        for offset in [
            DVec3::new(0.0, 2.0, 0.0),
            DVec3::new(0.0, -2.0, 0.0),
            DVec3::new(2.0, 0.0, 0.0),
            DVec3::new(-2.0, 0.0, 0.0),
            DVec3::new(0.0, 0.0, 2.0),
            DVec3::new(0.0, 0.0, -2.0),
        ] {
            let orig = target_center + offset;
            let dir = (target_center - orig).as_vec3().normalize();
            if let Some(hit) = raycast_voxel(&coll, orig, dir, 12.0)
                && hit.is_modded
            {
                hit_modded = Some(hit);
                break;
            }
        }
        let hit = hit_modded.expect("DDA raycast must hit a real modded mtr:* block");
        assert!(hit.block_id.starts_with("mtr:") || hit.block_id.starts_with("jsblock:"));
        assert!(hit.distance > 0.0 && hit.distance < 12.0);

        // 2. Verify WalkCollision lands cleanly on a real floor using sub-block collision_boxes!
        let mut pc = PlayerController::default();
        pc.eye_pos = DVec3::new(186.5, 74.0, -389.5);
        pc.mode = MovementMode::WalkCollision;
        let empty_snap = TransitSimSnapshot::default();
        for _ in 0..80 {
            pc.step(0.025, &coll, &empty_snap);
        }
        assert!(
            pc.on_ground && pc.eye_pos.y > 60.0 && pc.eye_pos.y < 75.0,
            "player should land on real station floor, got y={}, on_ground={}",
            pc.eye_pos.y,
            pc.on_ground
        );

        // 3. Verify TrainRide camera follows a real moving frankrail-tsc vehicle via persistent key!
        let world = load_mtr_overworld(&save).expect("load mtr overworld");
        let sim = TransitServerSim::start(world.clone());
        let snap1 = sim.snapshot.read().unwrap().clone();
        assert!(!snap1.cars.is_empty());
        pc.toggle_train_ride(&snap1);
        assert_eq!(pc.mode, MovementMode::TrainRide);
        assert!(pc.ride_key.is_some());
        pc.step(0.05, &coll, &snap1);
        let car1 = pc.find_riding_car(&snap1).expect("riding car must resolve by key");
        assert!(
            pc.eye_pos.distance(DVec3::new(
                car1.pos.x as f64,
                car1.pos.y as f64 + 2.35,
                car1.pos.z as f64,
            )) < 10.0,
            "TrainRide camera must attach directly to live frankrail-tsc vehicle"
        );

        // Verify persistent key survives another train inserting at index 0!
        let mut mutated = snap1.clone();
        let mut dummy_car = car1.clone();
        dummy_car.siding_id = -999_999;
        dummy_car.sim_vehicle_id = -888_888;
        dummy_car.pos = Vec3::new(9999.0, 99.0, 9999.0);
        mutated.cars.insert(0, dummy_car);
        let same_car = pc.find_riding_car(&mutated).expect("must track original car after index shift");
        assert_eq!(same_car.sim_vehicle_id, car1.sim_vehicle_id);
        assert_eq!(same_car.siding_id, car1.siding_id);

        // Verify C key switches CabDriver <-> ThirdPersonFollow smoothly!
        let cab_pos = pc.eye_pos;
        pc.toggle_train_camera();
        assert_eq!(pc.train_camera, TrainCameraView::ThirdPersonFollow);
        for _ in 0..30 {
            pc.step(0.05, &coll, &snap1);
        }
        assert!(
            pc.eye_pos.distance(cab_pos) > 3.0,
            "ThirdPersonFollow camera should pull back behind the train"
        );

        let prox = nearest_station_and_platform(&world, DVec3::new(186.5, 72.0, -389.5))
            .expect("find nearest station");
        assert!(
            prox.station_name.contains("树园北") || prox.station_name.contains("North Treetrunk"),
            "expected Shuyuan North, got {}",
            prox.station_name
        );
        let _ = sim.stop_and_stats();
    }

    #[test]
    fn automatic_lift_cabin_and_escalator_riding_and_sprint_fov() {
        use crate::sim::SimulatedLiftPose;
        use crate::world_loader::{CollisionChunk, CollisionPaletteEntry};
        use frankrail_block_models::Face;
        use std::sync::Arc;

        let coll = VoxelCollisionWorld::new(0, 128);
        // Build a synthetic chunk at (0, 0) with a rising escalator flight at x=4, z=4..8, y=10..13
        let mut pal = vec![CollisionPaletteEntry {
            name: "minecraft:air".into(),
            properties: String::new(),
            collision_boxes: Vec::new(),
            solid_collision: false,
            collision_height: 0.0,
            is_raycastable: false,
            is_modded: false,
            is_escalator: false,
            escalator_dir_up: None,
            is_climbable: false,
            is_liquid: false,
            facing: Face::North,
        }];
        pal.push(CollisionPaletteEntry {
            name: "mtr:escalator_step".into(),
            properties: "direction=true, facing=south, orientation=slope".into(),
            collision_boxes: vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]],
            solid_collision: true,
            collision_height: 0.5,
            is_raycastable: true,
            is_modded: true,
            is_escalator: true,
            escalator_dir_up: Some(true),
            is_climbable: false,
            is_liquid: false,
            facing: Face::South,
        });
        let mut sec0 = Box::new([0u16; 4096]);
        for step in 0..4usize {
            let y = 10 + step;
            let z = 4 + step;
            sec0[(y << 8) | (z << 4) | 4] = 1;
        }
        coll.insert_chunk(
            0,
            0,
            Arc::new(CollisionChunk {
                y_min: 0,
                y_max: 128,
                sec_y_min: 0,
                palette: pal,
                sections: vec![Some(sec0), None, None, None, None, None, None, None],
            }),
        );

        // 1. Escalator glide: stand on bottom step (4.5, 10.5, 4.5) with zero WASD input -> glides up!
        let mut pc = PlayerController::default();
        pc.mode = MovementMode::WalkCollision;
        pc.eye_pos = DVec3::new(4.5, 10.5 + PLAYER_EYE_HEIGHT, 4.5);
        pc.on_ground = true;
        let empty = TransitSimSnapshot::default();
        let start_z = pc.eye_pos.z;
        let start_y = pc.eye_pos.y;
        for _ in 0..35 {
            pc.step(0.03, &coll, &empty);
        }
        assert!(
            pc.eye_pos.z > start_z + 1.0 && pc.eye_pos.y > start_y + 0.5,
            "escalator must automatically glide player forward and upward: start=({start_z:.2},{start_y:.2}) end=({:.2},{:.2})",
            pc.eye_pos.z,
            pc.eye_pos.y
        );

        // 2. Lift cabin vertical tracking: stand inside rising lift cabin at (12.5, y, 12.5)
        let mut pc_lift = PlayerController::default();
        pc_lift.mode = MovementMode::WalkCollision;
        pc_lift.eye_pos = DVec3::new(12.5, 20.1 + PLAYER_EYE_HEIGHT, 12.5);
        for step in 0..25 {
            let lift_y = 20.0 + step as f32 * 0.25;
            let snap = TransitSimSnapshot {
                lifts: vec![SimulatedLiftPose {
                    lift_id: 7201100088013,
                    pos: Vec3::new(12.5, lift_y, 12.5),
                    size: Vec3::new(3.0, 2.2, 3.0),
                    yaw_rad: 0.0,
                    color_rgb: [0.2, 0.7, 0.9],
                    door_open: 0.0,
                    is_double_sided: false,
                    is_transparent: true,
                }],
                ..Default::default()
            };
            pc_lift.step(0.04, &coll, &snap);
        }
        assert_eq!(pc_lift.active_lift_id, Some(7201100088013));
        assert!(
            pc_lift.eye_pos.y > 25.0 + PLAYER_EYE_HEIGHT,
            "lift cabin must carry player vertically to top stop, got eye_y={:.2}",
            pc_lift.eye_pos.y
        );

        // 3. Sprint FOV boost (70 -> 78)
        let mut pc_fov = PlayerController::default();
        pc_fov.mode = MovementMode::FreeFly;
        pc_fov.input.forward = true;
        pc_fov.input.sprint = true;
        for _ in 0..30 {
            pc_fov.step(0.04, &coll, &empty);
        }
        assert!(
            pc_fov.current_fov_deg > 76.5,
            "sprint FOV should smoothly boost toward 78°, got {:.2}",
            pc_fov.current_fov_deg
        );
    }
}
