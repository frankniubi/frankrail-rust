//! Vanilla Minecraft 1.20.1 & MTR Real-Time OGG Vorbis Audio Engine.
//!
//! Runtime-loads genuine `.ogg` sound assets from the user's local Minecraft 1.20.1 installation
//! (`assets/indexes/5.json` + `assets/objects/<hh>/<hash>`) and local MTR mod JAR
//! (`assets/mtr/sounds/...`), decodes via pure-Rust `symphonia` (Ogg/Vorbis), and mixes up to 32
//! simultaneous pitched voices + looping train traction ambient sound directly onto `cpal` stereo
//! output (with automatic graceful fallback to silent headless mode when no audio device exists).

use ahash::AHashMap;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use serde::Deserialize;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

const MAX_ACTIVE_VOICES: usize = 32;

/// Configuration for discovering local Minecraft 1.20.1 + MTR `.ogg` sound assets.
#[derive(Clone, Debug)]
pub struct AudioConfig {
    pub mc_assets_dir: Option<PathBuf>,
    pub mtr_jar_path: Option<PathBuf>,
    pub master_volume: f32,
    pub headless: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            mc_assets_dir: discover_mc_assets_dir(),
            mtr_jar_path: discover_mtr_jar_path(),
            master_volume: 0.72,
            headless: false,
        }
    }
}

impl AudioConfig {
    pub fn headless() -> Self {
        Self {
            headless: true,
            ..Self::default()
        }
    }
}

fn discover_mc_assets_dir() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(r"C:\Users\frankniubi\Downloads\newmc\.minecraft\assets"),
        std::env::var_os("APPDATA")
            .map(|a| PathBuf::from(a).join(".minecraft").join("assets"))
            .unwrap_or_default(),
    ];
    candidates
        .into_iter()
        .find(|p| p.join("indexes").join("5.json").is_file() && p.join("objects").is_dir())
}

fn discover_mtr_jar_path() -> Option<PathBuf> {
    let mods_dir = PathBuf::from(r"C:\Users\frankniubi\Downloads\newmc\.minecraft\mods");
    let exact = mods_dir.join("MTR-fabric-4.0.5+1.20.1-frankrail-20261211.jar");
    if exact.is_file() {
        return Some(exact);
    }
    std::fs::read_dir(&mods_dir).ok()?.flatten().find_map(|e| {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        (name.starts_with("mtr-fabric-") && name.ends_with(".jar")).then(|| e.path())
    })
}

/// Vanilla Minecraft 1.20.1 + MTR block sound group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SoundMaterial {
    Stone,
    Grass,
    Wood,
    Gravel,
    Sand,
    Glass,
    Metal,
    Wool,
    Snow,
    Water,
    Ladder,
}

/// Map any Minecraft 1.20.1 or MTR/JCM block identifier to its authentic sound material.
pub fn material_for_block(block_id: &str) -> SoundMaterial {
    let name = block_id.split(':').next_back().unwrap_or(block_id);
    if block_id.starts_with("mtr:") || block_id.starts_with("jsblock:") {
        if name.contains("glass") || name.contains("pids") || name.contains("route_sign") {
            return SoundMaterial::Glass;
        }
        if name.contains("rail")
            || name.contains("apg")
            || name.contains("psd")
            || name.contains("escalator")
            || name.contains("lift")
            || name.contains("barrier")
            || name.contains("ticket")
            || name.contains("pole")
            || name.contains("sign")
        {
            return SoundMaterial::Metal;
        }
        return SoundMaterial::Stone;
    }

    if name.contains("water") {
        SoundMaterial::Water
    } else if name.contains("ladder") || name.contains("vine") || name.contains("scaffolding") {
        SoundMaterial::Ladder
    } else if name.contains("glass")
        || name.contains("pane")
        || name.contains("sea_lantern")
        || name.contains("glowstone")
        || name.contains("ice")
        || name.contains("beacon")
    {
        SoundMaterial::Glass
    } else if name.contains("iron")
        || name.contains("copper")
        || name.contains("metal")
        || name.contains("anvil")
        || name.contains("chain")
        || name.contains("rail")
        || name.contains("lantern")
        || name.contains("hopper")
        || name.contains("bell")
    {
        SoundMaterial::Metal
    } else if name.contains("wool") || name.contains("carpet") || name.contains("bed") {
        SoundMaterial::Wool
    } else if name.contains("snow") {
        SoundMaterial::Snow
    } else if name.contains("gravel") {
        SoundMaterial::Gravel
    } else if name.contains("sand") && !name.contains("sandstone") {
        SoundMaterial::Sand
    } else if name.contains("wood")
        || name.contains("plank")
        || name.contains("log")
        || name.contains("stem")
        || name.contains("oak")
        || name.contains("spruce")
        || name.contains("birch")
        || name.contains("jungle")
        || name.contains("acacia")
        || name.contains("mangrove")
        || name.contains("cherry")
        || name.contains("bamboo")
        || name.contains("crimson")
        || name.contains("warped")
        || name.contains("chest")
        || name.contains("barrel")
        || name.contains("sign")
        || name.contains("bookshelf")
        || name.contains("fence")
        || name.contains("door")
        || name.contains("trapdoor")
        || name.contains("crafting")
        || name.contains("banner")
    {
        if name.contains("leaves") {
            SoundMaterial::Grass
        } else {
            SoundMaterial::Wood
        }
    } else if name.contains("grass")
        || name.contains("leaves")
        || name.contains("moss")
        || name.contains("azalea")
        || name.contains("flower")
        || name.contains("fern")
        || name.contains("dirt")
        || name.contains("podzol")
        || name.contains("mycelium")
        || name.contains("mud")
        || name.contains("sapling")
        || name.contains("lily")
        || name.contains("bush")
    {
        SoundMaterial::Grass
    } else {
        SoundMaterial::Stone
    }
}

/// Decoded mono floating-point PCM waveform from an `.ogg` Vorbis clip.
#[derive(Clone, Debug)]
pub struct DecodedSound {
    pub samples_mono: Vec<f32>,
    pub sample_rate: u32,
}

impl DecodedSound {
    pub fn rms(&self) -> f32 {
        if self.samples_mono.is_empty() {
            return 0.0;
        }
        let sum_sq: f64 = self
            .samples_mono
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum();
        (sum_sq / self.samples_mono.len() as f64).sqrt() as f32
    }
}

/// Decode an in-memory `.ogg` Vorbis byte slice into normalized mono `f32` samples.
pub fn decode_ogg_vorbis(bytes: &[u8]) -> Result<DecodedSound, String> {
    let owned = bytes.to_vec();
    let mss = MediaSourceStream::new(Box::new(Cursor::new(owned)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("ogg");

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("symphonia probe failed: {e}"))?;

    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| "no default audio track in ogg".to_string())?;
    let track_id = track.id;
    let sample_rate = track.codec_params.sample_rate.unwrap_or(44_100);
    let channels = track
        .codec_params
        .channels
        .map(|c| c.count())
        .unwrap_or(1)
        .max(1);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("symphonia decoder init failed: {e}"))?;

    let mut samples_mono = Vec::with_capacity(sample_rate as usize / 2);
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => continue,
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count().max(channels);
        let mut sbuf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sbuf.copy_interleaved_ref(decoded);
        let interleaved = sbuf.samples();
        if ch == 1 {
            samples_mono.extend_from_slice(interleaved);
        } else {
            let inv = 1.0 / ch as f32;
            for frame in interleaved.chunks_exact(ch) {
                let sum: f32 = frame.iter().copied().sum();
                samples_mono.push(sum * inv);
            }
        }
    }

    if samples_mono.is_empty() {
        return Err("decoded ogg contained zero PCM frames".into());
    }
    Ok(DecodedSound {
        samples_mono,
        sample_rate,
    })
}

#[derive(Deserialize)]
struct McAssetIndex {
    objects: std::collections::HashMap<String, McAssetObj>,
}

#[derive(Deserialize)]
struct McAssetObj {
    hash: String,
}

struct ActiveVoice {
    clip: Arc<DecodedSound>,
    pos_frames: f64,
    pitch: f32,
    gain_l: f32,
    gain_r: f32,
}

struct LoopingVoice {
    clip: Option<Arc<DecodedSound>>,
    pos_frames: f64,
    target_volume: f32,
    current_volume: f32,
    pitch: f32,
}

struct MixerState {
    master_volume: f32,
    voices: Vec<ActiveVoice>,
    train_loop: LoopingVoice,
}

impl MixerState {
    fn render_stereo(&mut self, out: &mut [f32], out_sr: u32) {
        out.fill(0.0);
        let master = self.master_volume.clamp(0.0, 1.5);
        if master <= 0.0001 {
            self.voices.clear();
            return;
        }
        let sr_out = out_sr.max(8000) as f64;
        let frames = out.len() / 2;

        // Mix one-shot voices
        let mut i = 0;
        while i < self.voices.len() {
            let v = &mut self.voices[i];
            let samples = &v.clip.samples_mono;
            let len = samples.len();
            if len < 2 {
                self.voices.swap_remove(i);
                continue;
            }
            let step = (v.clip.sample_rate as f64 / sr_out) * (v.pitch as f64).clamp(0.25, 3.0);
            let mut finished = false;
            for f in 0..frames {
                let idx = v.pos_frames as usize;
                if idx + 1 >= len {
                    finished = true;
                    break;
                }
                let frac = (v.pos_frames - idx as f64) as f32;
                let s = samples[idx] * (1.0 - frac) + samples[idx + 1] * frac;
                out[f * 2] += s * v.gain_l * master;
                out[f * 2 + 1] += s * v.gain_r * master;
                v.pos_frames += step;
            }
            if finished {
                self.voices.swap_remove(i);
            } else {
                i += 1;
            }
        }

        // Mix smooth MTR train traction loop when riding / adjacent to active train
        if let Some(ref clip) = self.train_loop.clip {
            let samples = &clip.samples_mono;
            let len = samples.len();
            if len >= 2
                && (self.train_loop.target_volume > 0.002 || self.train_loop.current_volume > 0.002)
            {
                let step = (clip.sample_rate as f64 / sr_out)
                    * (self.train_loop.pitch as f64).clamp(0.4, 2.2);
                let len_f = len as f64;
                for f in 0..frames {
                    self.train_loop.current_volume +=
                        (self.train_loop.target_volume - self.train_loop.current_volume) * 0.0015;
                    let vol = self.train_loop.current_volume * master;
                    if vol > 0.0005 {
                        let idx = (self.train_loop.pos_frames as usize) % len;
                        let next = (idx + 1) % len;
                        let frac = (self.train_loop.pos_frames - self.train_loop.pos_frames.floor())
                            as f32;
                        let s = samples[idx] * (1.0 - frac) + samples[next] * frac;
                        out[f * 2] += s * vol;
                        out[f * 2 + 1] += s * vol;
                    }
                    self.train_loop.pos_frames += step;
                    if self.train_loop.pos_frames >= len_f {
                        self.train_loop.pos_frames -= len_f;
                    }
                }
            }
        }

        // Soft limiter prevents digital clipping when many sounds trigger simultaneously
        for sample in out.iter_mut() {
            let x = *sample;
            if x.abs() > 0.92 {
                *sample = x.tanh();
            }
        }
    }
}

/// Runtime telemetry for `VanillaAudioEngine`.
#[derive(Clone, Debug)]
pub struct AudioStats {
    pub backend_active: bool,
    pub device_sample_rate: u32,
    pub vanilla_sounds_indexed: usize,
    pub mtr_sounds_indexed: usize,
    pub decoded_clips_cached: usize,
    pub total_plays: u64,
}

/// Thread-safe polyphonic Vanilla Minecraft 1.20.1 + MTR sound engine.
pub struct VanillaAudioEngine {
    mc_assets_dir: Option<PathBuf>,
    mc_index: AHashMap<String, String>,
    mtr_jar_path: Option<PathBuf>,
    mtr_ogg_keys: Vec<String>,
    cache: Mutex<AHashMap<String, Arc<DecodedSound>>>,
    mixer: Arc<Mutex<MixerState>>,
    _stream: Option<cpal::Stream>,
    device_sample_rate: u32,
    backend_active: bool,
    rng_state: AtomicU64,
    total_plays: AtomicU64,
}

// `cpal::Stream` is kept alive solely by ownership inside `VanillaAudioEngine` (never accessed
// across threads after creation).
unsafe impl Send for VanillaAudioEngine {}
unsafe impl Sync for VanillaAudioEngine {}

impl VanillaAudioEngine {
    /// Create a live (or headless) audio engine, indexing local 1.20.1 `5.json` + MTR JAR sounds
    /// and pre-decoding core footsteps, block break/place, UI click, splash, and MTR train clips.
    pub fn new(config: AudioConfig) -> Self {
        let mut mc_index = AHashMap::new();
        if let Some(ref assets_dir) = config.mc_assets_dir {
            let idx_path = assets_dir.join("indexes").join("5.json");
            if let Ok(raw) = std::fs::read_to_string(&idx_path)
                && let Ok(parsed) = serde_json::from_str::<McAssetIndex>(&raw)
            {
                for (k, v) in parsed.objects {
                    if k.ends_with(".ogg") {
                        mc_index.insert(k, v.hash);
                    }
                }
            }
        }

        let mut mtr_ogg_keys = Vec::new();
        if let Some(ref jar_path) = config.mtr_jar_path
            && let Ok(file) = File::open(jar_path)
            && let Ok(archive) = zip::ZipArchive::new(file)
        {
            for name in archive.file_names().flatten() {
                if name.ends_with(".ogg") {
                    mtr_ogg_keys.push(name.into_owned());
                }
            }
        }

        let mixer = Arc::new(Mutex::new(MixerState {
            master_volume: config.master_volume.clamp(0.0, 1.0),
            voices: Vec::with_capacity(MAX_ACTIVE_VOICES),
            train_loop: LoopingVoice {
                clip: None,
                pos_frames: 0.0,
                target_volume: 0.0,
                current_volume: 0.0,
                pitch: 1.0,
            },
        }));

        let (stream, device_sample_rate, backend_active) = if config.headless {
            (None, 48_000, false)
        } else {
            Self::try_open_cpal_stream(Arc::clone(&mixer))
        };

        let engine = Self {
            mc_assets_dir: config.mc_assets_dir,
            mc_index,
            mtr_jar_path: config.mtr_jar_path,
            mtr_ogg_keys,
            cache: Mutex::new(AHashMap::new()),
            mixer,
            _stream: stream,
            device_sample_rate,
            backend_active,
            rng_state: AtomicU64::new(0x5EED_CAFE_1201_ABCD),
            total_plays: AtomicU64::new(0),
        };

        engine.prewarm_core_sounds();
        engine
    }

    fn try_open_cpal_stream(mixer: Arc<Mutex<MixerState>>) -> (Option<cpal::Stream>, u32, bool) {
        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            return (None, 48_000, false);
        };
        let Ok(default_cfg) = device.default_output_config() else {
            return (None, 48_000, false);
        };
        let sr = default_cfg.sample_rate().0;
        let channels = default_cfg.channels() as usize;
        let stream_cfg: cpal::StreamConfig = default_cfg.into();
        let err_fn = |err| log::debug!("cpal audio stream error: {err}");

        let build_res = device.build_output_stream(
            &stream_cfg,
            move |data: &mut [f32], _| {
                if channels == 2 {
                    mixer.lock().render_stereo(data, sr);
                } else if channels >= 1 {
                    let frames = data.len() / channels;
                    let mut stereo = vec![0.0f32; frames * 2];
                    mixer.lock().render_stereo(&mut stereo, sr);
                    for f in 0..frames {
                        let l = stereo[f * 2];
                        let r = stereo[f * 2 + 1];
                        let mono = 0.5 * (l + r);
                        for c in 0..channels {
                            data[f * channels + c] = match c {
                                0 => l,
                                1 => r,
                                _ => mono,
                            };
                        }
                    }
                }
            },
            err_fn,
            None,
        );

        match build_res {
            Ok(stream) => {
                if stream.play().is_ok() {
                    (Some(stream), sr, true)
                } else {
                    (None, sr, false)
                }
            }
            Err(_) => (None, sr, false),
        }
    }

    fn prewarm_core_sounds(&self) {
        let core_vanilla = [
            "minecraft/sounds/random/click.ogg",
            "minecraft/sounds/random/glass1.ogg",
            "minecraft/sounds/random/glass2.ogg",
            "minecraft/sounds/random/glass3.ogg",
            "minecraft/sounds/liquid/splash.ogg",
            "minecraft/sounds/liquid/heavy_splash.ogg",
            "minecraft/sounds/liquid/swim1.ogg",
            "minecraft/sounds/liquid/swim2.ogg",
            "minecraft/sounds/step/stone1.ogg",
            "minecraft/sounds/step/stone2.ogg",
            "minecraft/sounds/step/stone3.ogg",
            "minecraft/sounds/step/stone4.ogg",
            "minecraft/sounds/step/grass1.ogg",
            "minecraft/sounds/step/grass2.ogg",
            "minecraft/sounds/step/grass3.ogg",
            "minecraft/sounds/step/wood1.ogg",
            "minecraft/sounds/step/wood2.ogg",
            "minecraft/sounds/step/wood3.ogg",
            "minecraft/sounds/step/gravel1.ogg",
            "minecraft/sounds/step/gravel2.ogg",
            "minecraft/sounds/step/sand1.ogg",
            "minecraft/sounds/step/sand2.ogg",
            "minecraft/sounds/step/cloth1.ogg",
            "minecraft/sounds/step/cloth2.ogg",
            "minecraft/sounds/step/snow1.ogg",
            "minecraft/sounds/step/snow2.ogg",
            "minecraft/sounds/step/ladder1.ogg",
            "minecraft/sounds/step/ladder2.ogg",
            "minecraft/sounds/block/copper/step1.ogg",
            "minecraft/sounds/block/copper/step2.ogg",
            "minecraft/sounds/block/copper/break1.ogg",
            "minecraft/sounds/block/copper/break2.ogg",
            "minecraft/sounds/dig/stone1.ogg",
            "minecraft/sounds/dig/stone2.ogg",
            "minecraft/sounds/dig/grass1.ogg",
            "minecraft/sounds/dig/grass2.ogg",
            "minecraft/sounds/dig/wood1.ogg",
            "minecraft/sounds/dig/wood2.ogg",
            "minecraft/sounds/dig/gravel1.ogg",
            "minecraft/sounds/dig/sand1.ogg",
            "minecraft/sounds/dig/cloth1.ogg",
            "minecraft/sounds/dig/snow1.ogg",
        ];
        for key in core_vanilla {
            let _ = self.load_vanilla_clip(key);
        }

        // Prewarm MTR train door + traction loop sounds
        for mtr_key in [
            "assets/mtr/sounds/a_train/dooropn.ogg",
            "assets/mtr/sounds/a_train/doorcls.ogg",
            "assets/mtr/sounds/a_train/loop.ogg",
        ] {
            let _ = self.load_mtr_clip(mtr_key);
        }
        if let Some(loop_clip) = self.load_mtr_clip("assets/mtr/sounds/a_train/loop.ogg") {
            self.mixer.lock().train_loop.clip = Some(loop_clip);
        }
    }

    fn next_rand_u64(&self) -> u64 {
        let mut x = self.rng_state.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        x ^= x >> 30;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }

    fn rand_range(&self, lo: f32, hi: f32) -> f32 {
        let u = ((self.next_rand_u64() >> 40) as f32) / ((1u32 << 24) as f32);
        lo + (hi - lo) * u
    }

    fn pick_one<'a>(&self, slice: &'a [&'a str]) -> &'a str {
        let idx = (self.next_rand_u64() as usize) % slice.len();
        slice[idx]
    }

    /// Load & cache a vanilla 1.20.1 `.ogg` clip from `assets/objects/<hh>/<hash>`.
    pub fn load_vanilla_clip(&self, asset_key: &str) -> Option<Arc<DecodedSound>> {
        if let Some(hit) = self.cache.lock().get(asset_key).cloned() {
            return Some(hit);
        }
        let assets_dir = self.mc_assets_dir.as_ref()?;
        let hash = self.mc_index.get(asset_key)?;
        if hash.len() < 2 {
            return None;
        }
        let obj_path = assets_dir.join("objects").join(&hash[0..2]).join(hash);
        let bytes = std::fs::read(&obj_path).ok()?;
        let decoded = Arc::new(decode_ogg_vorbis(&bytes).ok()?);
        self.cache
            .lock()
            .insert(asset_key.to_string(), Arc::clone(&decoded));
        Some(decoded)
    }

    /// Load & cache an MTR mod `.ogg` clip directly from the local MTR JAR.
    pub fn load_mtr_clip(&self, jar_entry: &str) -> Option<Arc<DecodedSound>> {
        if let Some(hit) = self.cache.lock().get(jar_entry).cloned() {
            return Some(hit);
        }
        let jar_path = self.mtr_jar_path.as_ref()?;
        let file = File::open(jar_path).ok()?;
        let mut archive = zip::ZipArchive::new(file).ok()?;
        let mut entry = archive.by_name(jar_entry).ok()?;
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes).ok()?;
        let decoded = Arc::new(decode_ogg_vorbis(&bytes).ok()?);
        self.cache
            .lock()
            .insert(jar_entry.to_string(), Arc::clone(&decoded));
        Some(decoded)
    }

    fn enqueue_clip(&self, clip: Arc<DecodedSound>, volume: f32, pitch: f32, pan: f32) {
        let vol = volume.clamp(0.0, 1.5);
        if vol <= 0.001 {
            return;
        }
        let p = pan.clamp(-1.0, 1.0);
        let gain_l = vol * ((1.0 - p) * 0.5).sqrt() * 1.414;
        let gain_r = vol * ((1.0 + p) * 0.5).sqrt() * 1.414;
        let mut m = self.mixer.lock();
        if m.voices.len() >= MAX_ACTIVE_VOICES {
            m.voices.remove(0);
        }
        m.voices.push(ActiveVoice {
            clip,
            pos_frames: 0.0,
            pitch: pitch.clamp(0.4, 2.2),
            gain_l,
            gain_r,
        });
        self.total_plays.fetch_add(1, Ordering::Relaxed);
    }

    /// Play an authentic Vanilla 1.20.1 footstep sound for the given surface material.
    pub fn play_step(&self, material: SoundMaterial, volume: f32) {
        let candidates: &[&str] = match material {
            SoundMaterial::Stone | SoundMaterial::Glass => &[
                "minecraft/sounds/step/stone1.ogg",
                "minecraft/sounds/step/stone2.ogg",
                "minecraft/sounds/step/stone3.ogg",
                "minecraft/sounds/step/stone4.ogg",
                "minecraft/sounds/step/stone5.ogg",
                "minecraft/sounds/step/stone6.ogg",
            ],
            SoundMaterial::Grass => &[
                "minecraft/sounds/step/grass1.ogg",
                "minecraft/sounds/step/grass2.ogg",
                "minecraft/sounds/step/grass3.ogg",
                "minecraft/sounds/step/grass4.ogg",
                "minecraft/sounds/step/grass5.ogg",
                "minecraft/sounds/step/grass6.ogg",
            ],
            SoundMaterial::Wood => &[
                "minecraft/sounds/step/wood1.ogg",
                "minecraft/sounds/step/wood2.ogg",
                "minecraft/sounds/step/wood3.ogg",
                "minecraft/sounds/step/wood4.ogg",
                "minecraft/sounds/step/wood5.ogg",
                "minecraft/sounds/step/wood6.ogg",
            ],
            SoundMaterial::Gravel => &[
                "minecraft/sounds/step/gravel1.ogg",
                "minecraft/sounds/step/gravel2.ogg",
                "minecraft/sounds/step/gravel3.ogg",
                "minecraft/sounds/step/gravel4.ogg",
            ],
            SoundMaterial::Sand => &[
                "minecraft/sounds/step/sand1.ogg",
                "minecraft/sounds/step/sand2.ogg",
                "minecraft/sounds/step/sand3.ogg",
                "minecraft/sounds/step/sand4.ogg",
                "minecraft/sounds/step/sand5.ogg",
            ],
            SoundMaterial::Metal => &[
                "minecraft/sounds/block/copper/step1.ogg",
                "minecraft/sounds/block/copper/step2.ogg",
                "minecraft/sounds/block/copper/step3.ogg",
                "minecraft/sounds/block/copper/step4.ogg",
                "minecraft/sounds/block/copper/step5.ogg",
                "minecraft/sounds/block/copper/step6.ogg",
            ],
            SoundMaterial::Wool => &[
                "minecraft/sounds/step/cloth1.ogg",
                "minecraft/sounds/step/cloth2.ogg",
                "minecraft/sounds/step/cloth3.ogg",
                "minecraft/sounds/step/cloth4.ogg",
            ],
            SoundMaterial::Snow => &[
                "minecraft/sounds/step/snow1.ogg",
                "minecraft/sounds/step/snow2.ogg",
                "minecraft/sounds/step/snow3.ogg",
                "minecraft/sounds/step/snow4.ogg",
            ],
            SoundMaterial::Ladder => &[
                "minecraft/sounds/step/ladder1.ogg",
                "minecraft/sounds/step/ladder2.ogg",
                "minecraft/sounds/step/ladder3.ogg",
                "minecraft/sounds/step/ladder4.ogg",
                "minecraft/sounds/step/ladder5.ogg",
            ],
            SoundMaterial::Water => &[
                "minecraft/sounds/liquid/swim1.ogg",
                "minecraft/sounds/liquid/swim2.ogg",
                "minecraft/sounds/liquid/swim3.ogg",
                "minecraft/sounds/liquid/swim4.ogg",
            ],
        };
        let key = self.pick_one(candidates);
        if let Some(clip) = self.load_vanilla_clip(key) {
            let pitch = self.rand_range(0.92, 1.08);
            self.enqueue_clip(clip, volume * 0.30, pitch, self.rand_range(-0.12, 0.12));
        }
    }

    fn dig_candidates(material: SoundMaterial) -> &'static [&'static str] {
        match material {
            SoundMaterial::Glass => &[
                "minecraft/sounds/random/glass1.ogg",
                "minecraft/sounds/random/glass2.ogg",
                "minecraft/sounds/random/glass3.ogg",
            ],
            SoundMaterial::Metal => &[
                "minecraft/sounds/block/copper/break1.ogg",
                "minecraft/sounds/block/copper/break2.ogg",
                "minecraft/sounds/block/copper/break3.ogg",
                "minecraft/sounds/block/copper/break4.ogg",
            ],
            SoundMaterial::Grass => &[
                "minecraft/sounds/dig/grass1.ogg",
                "minecraft/sounds/dig/grass2.ogg",
                "minecraft/sounds/dig/grass3.ogg",
                "minecraft/sounds/dig/grass4.ogg",
            ],
            SoundMaterial::Wood | SoundMaterial::Ladder => &[
                "minecraft/sounds/dig/wood1.ogg",
                "minecraft/sounds/dig/wood2.ogg",
                "minecraft/sounds/dig/wood3.ogg",
                "minecraft/sounds/dig/wood4.ogg",
            ],
            SoundMaterial::Gravel => &[
                "minecraft/sounds/dig/gravel1.ogg",
                "minecraft/sounds/dig/gravel2.ogg",
                "minecraft/sounds/dig/gravel3.ogg",
                "minecraft/sounds/dig/gravel4.ogg",
            ],
            SoundMaterial::Sand => &[
                "minecraft/sounds/dig/sand1.ogg",
                "minecraft/sounds/dig/sand2.ogg",
                "minecraft/sounds/dig/sand3.ogg",
                "minecraft/sounds/dig/sand4.ogg",
            ],
            SoundMaterial::Wool => &[
                "minecraft/sounds/dig/cloth1.ogg",
                "minecraft/sounds/dig/cloth2.ogg",
                "minecraft/sounds/dig/cloth3.ogg",
                "minecraft/sounds/dig/cloth4.ogg",
            ],
            SoundMaterial::Snow => &[
                "minecraft/sounds/dig/snow1.ogg",
                "minecraft/sounds/dig/snow2.ogg",
                "minecraft/sounds/dig/snow3.ogg",
                "minecraft/sounds/dig/snow4.ogg",
            ],
            SoundMaterial::Water => &[
                "minecraft/sounds/liquid/splash.ogg",
                "minecraft/sounds/liquid/splash2.ogg",
            ],
            SoundMaterial::Stone => &[
                "minecraft/sounds/dig/stone1.ogg",
                "minecraft/sounds/dig/stone2.ogg",
                "minecraft/sounds/dig/stone3.ogg",
                "minecraft/sounds/dig/stone4.ogg",
            ],
        }
    }

    /// Play authentic Vanilla 1.20.1 block-break sound.
    pub fn play_dig_break(&self, material: SoundMaterial) {
        let key = self.pick_one(Self::dig_candidates(material));
        if let Some(clip) = self.load_vanilla_clip(key) {
            let pitch = self.rand_range(0.86, 1.06);
            self.enqueue_clip(clip, 0.72, pitch, 0.0);
        }
    }

    /// Play authentic Vanilla 1.20.1 block-place sound (`~0.80` pitch of dig sound, matching MC).
    pub fn play_place(&self, material: SoundMaterial) {
        let candidates = if material == SoundMaterial::Glass {
            Self::dig_candidates(SoundMaterial::Stone)
        } else {
            Self::dig_candidates(material)
        };
        let key = self.pick_one(candidates);
        if let Some(clip) = self.load_vanilla_clip(key) {
            let pitch = self.rand_range(0.76, 0.88);
            self.enqueue_clip(clip, 0.65, pitch, 0.0);
        }
    }

    /// Play authentic Vanilla Minecraft GUI button click (`random/click.ogg`).
    pub fn play_ui_click(&self) {
        if let Some(clip) = self.load_vanilla_clip("minecraft/sounds/random/click.ogg") {
            self.enqueue_clip(clip, 0.45, 1.0, 0.0);
        }
    }

    /// Play water entry splash (`liquid/splash.ogg` or `liquid/heavy_splash.ogg`).
    pub fn play_splash(&self, heavy: bool) {
        let key = if heavy {
            "minecraft/sounds/liquid/heavy_splash.ogg"
        } else {
            "minecraft/sounds/liquid/splash.ogg"
        };
        if let Some(clip) = self.load_vanilla_clip(key) {
            self.enqueue_clip(clip, 0.60, self.rand_range(0.90, 1.12), 0.0);
        }
    }

    /// Play water swimming stroke (`liquid/swim1..4.ogg`).
    pub fn play_swim(&self) {
        let key = self.pick_one(&[
            "minecraft/sounds/liquid/swim1.ogg",
            "minecraft/sounds/liquid/swim2.ogg",
            "minecraft/sounds/liquid/swim3.ogg",
            "minecraft/sounds/liquid/swim4.ogg",
        ]);
        if let Some(clip) = self.load_vanilla_clip(key) {
            self.enqueue_clip(clip, 0.38, self.rand_range(0.85, 1.15), 0.0);
        }
    }

    /// Play authentic MTR train door chime & pneumatic open/close sound from the MTR mod JAR.
    pub fn play_mtr_door(&self, open: bool, volume: f32) {
        let key = if open {
            "assets/mtr/sounds/a_train/dooropn.ogg"
        } else {
            "assets/mtr/sounds/a_train/doorcls.ogg"
        };
        if let Some(clip) = self.load_mtr_clip(key) {
            self.enqueue_clip(clip, volume.clamp(0.0, 1.0) * 0.55, 1.0, 0.0);
        }
    }

    /// Smoothly modulate the looping MTR train traction motor ambient audio (`volume = 0` silences).
    pub fn set_train_loop(&self, volume: f32, pitch: f32) {
        let mut m = self.mixer.lock();
        m.train_loop.target_volume = volume.clamp(0.0, 0.85);
        m.train_loop.pitch = pitch.clamp(0.6, 1.75);
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.mixer.lock().master_volume = volume.clamp(0.0, 1.0);
    }

    pub fn master_volume(&self) -> f32 {
        self.mixer.lock().master_volume
    }

    /// Deterministically render mixed stereo PCM into a caller-supplied buffer (useful for tests).
    pub fn mix_into_buffer(&self, out_stereo: &mut [f32], sample_rate: u32) {
        self.mixer.lock().render_stereo(out_stereo, sample_rate);
    }

    pub fn stats(&self) -> AudioStats {
        AudioStats {
            backend_active: self.backend_active,
            device_sample_rate: self.device_sample_rate,
            vanilla_sounds_indexed: self.mc_index.len(),
            mtr_sounds_indexed: self.mtr_ogg_keys.len(),
            decoded_clips_cached: self.cache.lock().len(),
            total_plays: self.total_plays.load(Ordering::Relaxed),
        }
    }

    /// Check whether a custom asset directory has valid 1.20.1 `5.json`.
    pub fn has_vanilla_assets_at(dir: &Path) -> bool {
        dir.join("indexes").join("5.json").is_file() && dir.join("objects").is_dir()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_vanilla_1_20_1_and_mtr_jar_ogg_libraries() {
        let engine = VanillaAudioEngine::new(AudioConfig::headless());
        let st = engine.stats();
        println!("AudioStats: {st:?}");
        assert!(
            st.vanilla_sounds_indexed >= 3000,
            "expected >=3000 vanilla 1.20.1 OGG sounds in 5.json, got {}",
            st.vanilla_sounds_indexed
        );
        assert!(
            st.mtr_sounds_indexed >= 1000,
            "expected >=1000 MTR JAR OGG sounds, got {}",
            st.mtr_sounds_indexed
        );
        assert!(
            st.decoded_clips_cached >= 40,
            "core sounds must be prewarmed, got {}",
            st.decoded_clips_cached
        );
    }

    #[test]
    fn decodes_all_sound_materials_and_mtr_train_clips_with_nonzero_rms() {
        let engine = VanillaAudioEngine::new(AudioConfig::headless());
        let check_keys = [
            "minecraft/sounds/random/click.ogg",
            "minecraft/sounds/random/glass1.ogg",
            "minecraft/sounds/liquid/splash.ogg",
            "minecraft/sounds/step/stone1.ogg",
            "minecraft/sounds/step/grass1.ogg",
            "minecraft/sounds/step/wood1.ogg",
            "minecraft/sounds/block/copper/step1.ogg",
            "minecraft/sounds/dig/stone1.ogg",
        ];
        for key in check_keys {
            let clip = engine
                .load_vanilla_clip(key)
                .unwrap_or_else(|| panic!("failed to decode vanilla clip {key}"));
            assert!(clip.sample_rate >= 11025);
            assert!(clip.rms() > 0.001, "clip {key} had silent RMS {}", clip.rms());
            assert!(clip.samples_mono.iter().all(|s| s.is_finite()));
        }

        for mtr_key in [
            "assets/mtr/sounds/a_train/dooropn.ogg",
            "assets/mtr/sounds/a_train/doorcls.ogg",
            "assets/mtr/sounds/a_train/loop.ogg",
        ] {
            let clip = engine
                .load_mtr_clip(mtr_key)
                .unwrap_or_else(|| panic!("failed to decode MTR clip {mtr_key}"));
            assert!(clip.rms() > 0.001, "MTR clip {mtr_key} silent");
        }
    }

    #[test]
    fn polyphonic_software_mixer_renders_clean_non_clipping_stereo() {
        let engine = VanillaAudioEngine::new(AudioConfig::headless());
        engine.play_step(SoundMaterial::Stone, 1.0);
        engine.play_dig_break(SoundMaterial::Glass);
        engine.play_place(SoundMaterial::Wood);
        engine.play_ui_click();
        engine.play_mtr_door(true, 0.9);
        engine.set_train_loop(0.35, 1.15);

        let mut buf = vec![0.0f32; 4800 * 2]; // 100ms @ 48kHz stereo
        engine.mix_into_buffer(&mut buf, 48_000);

        let peak = buf.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        let rms = (buf.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / buf.len() as f64)
            .sqrt();
        println!("Mixed 100ms stereo: peak={peak:.4}, rms={rms:.4}");
        assert!(peak > 0.05 && peak <= 1.0, "bad peak {peak}");
        assert!(rms > 0.005, "bad rms {rms}");
        assert!(engine.stats().total_plays >= 5);
    }

    #[test]
    fn material_classifier_maps_vanilla_and_mtr_blocks_accurately() {
        assert_eq!(material_for_block("minecraft:calcite"), SoundMaterial::Stone);
        assert_eq!(material_for_block("minecraft:grass_block"), SoundMaterial::Grass);
        assert_eq!(material_for_block("minecraft:cherry_leaves"), SoundMaterial::Grass);
        assert_eq!(material_for_block("minecraft:oak_planks"), SoundMaterial::Wood);
        assert_eq!(material_for_block("minecraft:glass_pane"), SoundMaterial::Glass);
        assert_eq!(material_for_block("minecraft:water"), SoundMaterial::Water);
        assert_eq!(material_for_block("mtr:escalator_step"), SoundMaterial::Metal);
        assert_eq!(material_for_block("mtr:apg_glass"), SoundMaterial::Glass);
        assert_eq!(material_for_block("mtr:platform"), SoundMaterial::Stone);
        assert_eq!(material_for_block("minecraft:red_bed"), SoundMaterial::Wool);
    }
}
