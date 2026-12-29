//! WASAPI capture: a recoverable 16 kHz mono WAV is written continuously.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{
    fs::File,
    io::BufWriter,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
};

type Writer = hound::WavWriter<BufWriter<File>>;
const CHUNK: usize = 320;
type Block = ([i16; CHUNK], usize);
pub struct Capture {
    stream: cpal::Stream,
    writer: JoinHandle<Result<(), String>>,
    error: Arc<Mutex<Option<String>>>,
    overflow: Arc<AtomicBool>,
}
struct Batch {
    tx: SyncSender<Block>,
    data: [i16; CHUNK],
    len: usize,
    overflow: Arc<AtomicBool>,
}
impl Batch {
    fn push(&mut self, sample: i16) -> bool {
        if self.overflow.load(Ordering::Relaxed) {
            return false;
        }
        self.data[self.len] = sample;
        self.len += 1;
        if self.len == CHUNK {
            self.submit();
        }
        !self.overflow.load(Ordering::Relaxed)
    }
    fn submit(&mut self) {
        if self.len != 0 && self.tx.try_send((self.data, self.len)).is_err() {
            self.overflow.store(true, Ordering::Release);
        }
        self.len = 0;
    }
}
impl Drop for Batch {
    fn drop(&mut self) {
        self.submit();
    }
}
fn write_blocks(mut w: Writer, rx: Receiver<Block>) -> Result<(), String> {
    let mut since_flush = 0usize;
    while let Ok((block, n)) = rx.recv() {
        for sample in &block[..n] {
            w.write_sample(*sample).map_err(|e| e.to_string())?;
        }
        since_flush += n;
        if since_flush >= 16000 {
            w.flush().map_err(|e| e.to_string())?;
            since_flush = 0;
        }
    }
    w.finalize().map_err(|e| e.to_string())
}

struct Resampler {
    phase: u32,
    sum: f32,
    count: u32,
}
impl Resampler {
    fn push(&mut self, sample: f32, rate: u32, mut output: impl FnMut(f32)) {
        self.sum += sample;
        self.count += 1;
        self.phase += 16000;
        if self.phase >= rate {
            let value = self.sum / self.count as f32;
            while self.phase >= rate {
                self.phase -= rate;
                output(value);
            }
            self.sum = 0.0;
            self.count = 0;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stream<T: cpal::SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tx: SyncSender<Block>,
    overflow: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    samples: Arc<AtomicU32>,
    level: Arc<AtomicU32>,
    gain: f32,
    gate: f32,
    max: u32,
    convert: impl Fn(T) -> f32 + Send + 'static,
) -> Result<cpal::Stream, String> {
    let channels = config.channels as usize;
    let rate = config.sample_rate.0;
    let mut resampler = Resampler {
        phase: 0,
        sum: 0.0,
        count: 0,
    };
    let mut batch = Batch {
        tx,
        data: [0; CHUNK],
        len: 0,
        overflow,
    };
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                if batch.overflow.load(Ordering::Relaxed) {
                    return;
                }
                let mut n = samples.load(Ordering::Relaxed);
                let mut peak = 0.0f32;
                for frame in data.chunks_exact(channels) {
                    if n >= max {
                        break;
                    }
                    let s = frame.iter().copied().map(&convert).sum::<f32>() / channels as f32;
                    let s = (s * gain).clamp(-1.0, 1.0);
                    peak = peak.max(s.abs());
                    let s = if s.abs() < gate { 0.0 } else { s };
                    resampler.push(s, rate, |value| {
                        if n < max && batch.push((value * 32767.0) as i16) {
                            n += 1;
                        }
                    });
                    if batch.overflow.load(Ordering::Relaxed) {
                        break;
                    }
                }
                samples.store(n, Ordering::Release);
                level.store((peak * 100.0) as u32, Ordering::Relaxed);
            },
            move |e| {
                if let Ok(mut s) = error.lock() {
                    *s = Some(e.to_string());
                }
            },
            None,
        )
        .map_err(|e| e.to_string())
}

impl Capture {
    pub fn start(
        path: &Path,
        mic: u32,
        gain: u32,
        gate: u32,
        seconds: u32,
        samples: Arc<AtomicU32>,
        level: Arc<AtomicU32>,
    ) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = if mic == 0 {
            host.default_input_device()
        } else {
            host.input_devices()
                .map_err(|e| e.to_string())?
                .nth((mic - 1) as usize)
        }
        .ok_or("Мікрофон недоступний")?;
        let supported = device.default_input_config().map_err(|e| e.to_string())?;
        let config: cpal::StreamConfig = supported.clone().into();
        if config.channels == 0 || config.sample_rate.0 == 0 {
            return Err("Некоректний формат мікрофона".into());
        }
        let w = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 16000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::sync_channel(128);
        let error = Arc::new(Mutex::new(None));
        let overflow = Arc::new(AtomicBool::new(false));
        let gain = gain as f32 / 100.0;
        let gate = gate as f32 / 1000.0;
        let max = seconds * 16000;
        macro_rules! build {
            ($t:ty, $c:expr) => {
                stream::<$t>(
                    &device,
                    &config,
                    tx.clone(),
                    overflow.clone(),
                    error.clone(),
                    samples,
                    level,
                    gain,
                    gate,
                    max,
                    $c,
                )
            };
        }
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build!(f32, |v| v),
            cpal::SampleFormat::I16 => build!(i16, |v| v as f32 / 32768.0),
            cpal::SampleFormat::U16 => build!(u16, |v| (v as f32 - 32768.0) / 32768.0),
            cpal::SampleFormat::I32 => build!(i32, |v| v as f32 / 2147483648.0),
            _ => Err("Формат мікрофона не підтримується".into()),
        }?;
        drop(tx);
        let writer = thread::spawn(move || write_blocks(w, rx));
        if let Err(e) = stream.play() {
            drop(stream);
            let _ = writer.join();
            return Err(e.to_string());
        }
        Ok(Self {
            stream,
            writer,
            error,
            overflow,
        })
    }
    pub fn finish(self) -> Result<(), String> {
        drop(self.stream);
        self.writer
            .join()
            .map_err(|_| "Помилка потоку запису".to_string())??;
        if self.overflow.load(Ordering::Acquire) {
            return Err("Запис перервано: черга аудіо переповнена".into());
        }
        if let Some(e) = self.error.lock().map_err(|e| e.to_string())?.take() {
            Err(e)
        } else {
            Ok(())
        }
    }
}

pub fn devices() -> String {
    let mut lines = vec!["0 — системний мікрофон".to_string()];
    if let Ok(devices) = cpal::default_host().input_devices() {
        for (i, d) in devices.enumerate() {
            lines.push(format!("{} — {}", i + 1, d.name().unwrap_or_default()));
        }
    }
    lines.join("\n")
}

#[test]
fn resample_count() {
    let mut r = Resampler {
        phase: 0,
        sum: 0.0,
        count: 0,
    };
    let mut n = 0;
    for _ in 0..48000 {
        r.push(0.25, 48000, |v| {
            assert!((v - 0.25).abs() < 0.001);
            n += 1;
        });
    }
    assert_eq!(n, 16000);
}

#[test]
fn buffered_writer_keeps_partial_block() {
    let path = std::env::temp_dir().join(format!("hvk-queue-{}.wav", std::process::id()));
    let w = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 16000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    let (tx, rx) = mpsc::sync_channel(4);
    let overflow = Arc::new(AtomicBool::new(false));
    {
        let mut b = Batch {
            tx,
            data: [0; CHUNK],
            len: 0,
            overflow: overflow.clone(),
        };
        for _ in 0..321 {
            assert!(b.push(100));
        }
    }
    write_blocks(w, rx).unwrap();
    let wav = hound::WavReader::open(&path).unwrap();
    assert_eq!(wav.duration(), 321);
    drop(wav);
    let _ = std::fs::remove_file(path);
    assert!(!overflow.load(Ordering::Acquire));
}
