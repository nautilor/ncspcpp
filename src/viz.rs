//! Audio visualizer data: captures the system output monitor (PipeWire / PulseAudio via `parec`)
//! and turns it into spectrum bands and a waveform, like ncmpcpp's visualizer.

use std::f32::consts::PI;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub const BANDS: usize = 96;
const RATE: usize = 44_100;
const FFT_N: usize = 2048;
const WAVE_N: usize = 1024;

#[derive(Default)]
pub struct VizData {
    /// Spectrum, 0..1 per band (low to high frequency), already smoothed.
    pub bands: Vec<f32>,
    /// Most recent samples, -1..1.
    pub wave: Vec<f32>,
    pub error: Option<String>,
    pub got_audio: bool,
}

/// Running capture; dropping it stops `parec`.
pub struct Viz {
    pub data: Arc<Mutex<VizData>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Viz {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Viz {
    #[cfg(test)]
    pub fn fake(d: VizData) -> Viz {
        Viz { data: Arc::new(Mutex::new(d)), task: tokio::spawn(async {}) }
    }

    pub fn start(source: String) -> Viz {
        let data = Arc::new(Mutex::new(VizData::default()));
        let d = data.clone();
        let task = tokio::spawn(async move {
            if let Err(e) = capture(&source, &d).await {
                d.lock().unwrap().error = Some(e);
            }
        });
        Viz { data, task }
    }
}

async fn capture(source: &str, data: &Mutex<VizData>) -> Result<(), String> {
    let mut child = Command::new("parec")
        .args(["-d", source, "--format=s16le", "--rate=44100", "--channels=1", "--latency-msec=20", "--raw"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot run parec ({e}); install pulseaudio-utils / pipewire-pulse"))?;
    let mut out = child.stdout.take().ok_or("no parec output")?;
    let mut buf = vec![0u8; 4096];
    let mut ring: Vec<f32> = vec![0.0; FFT_N];
    let mut carry: Option<u8> = None;
    loop {
        let n = out.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err(format!("audio capture from '{source}' stopped (is PipeWire/PulseAudio running?)"));
        }
        let mut bytes: Vec<u8> = carry.take().into_iter().collect();
        bytes.extend_from_slice(&buf[..n]);
        if bytes.len() % 2 == 1 {
            carry = bytes.pop();
        }
        let new: Vec<f32> = bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        if new.len() >= FFT_N {
            ring.copy_from_slice(&new[new.len() - FFT_N..]);
        } else {
            ring.drain(..new.len());
            ring.extend_from_slice(&new);
        }
        let raw = analyze(&ring);
        let mut d = data.lock().unwrap();
        if d.bands.len() != BANDS {
            d.bands = vec![0.0; BANDS];
        }
        for (b, r) in d.bands.iter_mut().zip(raw) {
            *b = r.max(*b * 0.82);
        }
        d.wave = ring[FFT_N - WAVE_N..].to_vec();
        d.got_audio = d.got_audio || ring.iter().any(|s| s.abs() > 1e-4);
    }
}

/// Spectrum of the last `FFT_N` samples as BANDS log-spaced values in 0..1.
pub fn analyze(samples: &[f32]) -> Vec<f32> {
    let mut re: Vec<f32> = samples.iter().enumerate().map(|(i, s)| s * (0.5 - 0.5 * (2.0 * PI * i as f32 / (FFT_N as f32 - 1.0)).cos())).collect();
    let mut im = vec![0.0f32; FFT_N];
    fft(&mut re, &mut im);
    let mag: Vec<f32> = (0..FFT_N / 2).map(|i| (re[i] * re[i] + im[i] * im[i]).sqrt() / (FFT_N as f32 / 4.0)).collect();
    let (f_lo, f_hi) = (45.0f32, 16_000.0f32);
    let bin = |f: f32| f * FFT_N as f32 / RATE as f32;
    (0..BANDS)
        .map(|k| {
            let a = f_lo * (f_hi / f_lo).powf(k as f32 / BANDS as f32);
            let b = f_lo * (f_hi / f_lo).powf((k + 1) as f32 / BANDS as f32);
            let (lo, hi) = (bin(a), bin(b));
            let m = if hi - lo < 1.0 {
                // narrower than a bin: interpolate
                let c = (lo + hi) / 2.0;
                let i = c.floor() as usize;
                let t = c - i as f32;
                mag[i.min(mag.len() - 1)] * (1.0 - t) + mag[(i + 1).min(mag.len() - 1)] * t
            } else {
                mag[lo.ceil() as usize..=(hi.floor() as usize).min(mag.len() - 1)].iter().cloned().fold(0.0, f32::max)
            };
            let centre = (a * b).sqrt();
            let db = 20.0 * m.max(1e-6).log10() + 3.0 * (centre / 200.0).log2().max(0.0); // tilt: highs carry less energy
            ((db + 62.0) / 62.0).clamp(0.0, 1.0)
        })
        .collect()
}

fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * PI / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let nr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nr;
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_peaks_in_the_right_band() {
        let s: Vec<f32> = (0..FFT_N).map(|i| 0.8 * (2.0 * PI * 1000.0 * i as f32 / RATE as f32).sin()).collect();
        let b = analyze(&s);
        let peak = b.iter().enumerate().max_by(|a, c| a.1.partial_cmp(c.1).unwrap()).unwrap().0;
        let expect = (BANDS as f32 * (1000.0f32 / 45.0).ln() / (16_000.0f32 / 45.0).ln()) as usize;
        assert!(peak.abs_diff(expect) <= 2, "peak {peak} expected ~{expect}");
        assert!(b[peak] > 0.7);
        assert!(analyze(&vec![0.0; FFT_N]).iter().all(|v| *v == 0.0));
    }
}
