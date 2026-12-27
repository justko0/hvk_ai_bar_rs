//! WASAPI capture: a recoverable 16 kHz mono WAV is written continuously.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{fs::File, io::BufWriter, path::Path, sync::{Arc, Mutex, atomic::{AtomicU32, Ordering}}};

type Writer = hound::WavWriter<BufWriter<File>>;
pub struct Capture { stream: cpal::Stream, writer: Arc<Mutex<Option<Writer>>>, error: Arc<Mutex<Option<String>>> }

struct Resampler { phase: u32, sum: f32, count: u32 }
impl Resampler {
    fn push(&mut self, sample: f32, rate: u32, mut output: impl FnMut(f32)) {
        self.sum += sample; self.count += 1; self.phase += 16000;
        if self.phase >= rate {
            let value = self.sum / self.count as f32;
            while self.phase >= rate { self.phase -= rate; output(value); }
            self.sum = 0.0; self.count = 0;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stream<T: cpal::SizedSample>(device: &cpal::Device, config: &cpal::StreamConfig,
    writer: Arc<Mutex<Option<Writer>>>, error: Arc<Mutex<Option<String>>>,
    samples: Arc<AtomicU32>, level: Arc<AtomicU32>, gain: f32, gate: f32, max: u32,
    convert: impl Fn(T) -> f32 + Send + 'static) -> Result<cpal::Stream,String> {
    let channels = config.channels as usize; let rate = config.sample_rate.0;
    let mut resampler = Resampler { phase: 0, sum: 0.0, count: 0 };
    let err = error.clone(); let mut next_flush = 16000;
    device.build_input_stream(config, move |data: &[T], _| {
        let Ok(mut lock) = writer.lock() else { return; };
        let Some(w) = lock.as_mut() else { return; };
        let mut n = samples.load(Ordering::Relaxed); let mut peak = 0.0f32;
        for frame in data.chunks_exact(channels) {
            if n >= max { break; }
            let s = frame.iter().copied().map(&convert).sum::<f32>() / channels as f32;
            let s = (s * gain).clamp(-1.0, 1.0); peak = peak.max(s.abs());
            let s = if s.abs() < gate { 0.0 } else { s };
            let mut failure = None;
            resampler.push(s, rate, |value| {
                if n < max && failure.is_none() {
                    match w.write_sample((value * 32767.0) as i16) { Ok(()) => n += 1, Err(e) => failure = Some(e.to_string()) }
                }
            });
            if let Some(e) = failure { if let Ok(mut e2) = err.lock() { *e2 = Some(e); } break; }
        }
        samples.store(n, Ordering::Release);
        level.store((peak * 100.0) as u32, Ordering::Relaxed);
        if n >= next_flush { if let Err(e) = w.flush() { if let Ok(mut e2) = err.lock() { *e2 = Some(e.to_string()); } } next_flush = n.saturating_add(16000); }
    }, move |e| { if let Ok(mut s) = error.lock() { *s = Some(e.to_string()); } }, None).map_err(|e| e.to_string())
}

impl Capture {
    pub fn start(path: &Path, mic: u32, gain: u32, gate: u32, seconds: u32, samples: Arc<AtomicU32>, level: Arc<AtomicU32>) -> Result<Self,String> {
        let host = cpal::default_host();
        let device = if mic == 0 { host.default_input_device() } else { host.input_devices().map_err(|e| e.to_string())?.nth((mic-1) as usize) }.ok_or("Мікрофон недоступний")?;
        let supported = device.default_input_config().map_err(|e| e.to_string())?;
        let config: cpal::StreamConfig = supported.clone().into();
        if config.channels == 0 || config.sample_rate.0 == 0 { return Err("Некоректний формат мікрофона".into()); }
        let w = hound::WavWriter::create(path, hound::WavSpec { channels: 1, sample_rate: 16000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).map_err(|e| e.to_string())?;
        let writer = Arc::new(Mutex::new(Some(w))); let error = Arc::new(Mutex::new(None));
        let gain = gain as f32 / 100.0; let gate = gate as f32 / 1000.0; let max = seconds * 16000;
        macro_rules! build { ($t:ty, $c:expr) => { stream::<$t>(&device, &config, writer.clone(), error.clone(), samples, level, gain, gate, max, $c) } }
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build!(f32, |v| v),
            cpal::SampleFormat::I16 => build!(i16, |v| v as f32 / 32768.0),
            cpal::SampleFormat::U16 => build!(u16, |v| (v as f32 - 32768.0)/32768.0),
            cpal::SampleFormat::I32 => build!(i32, |v| v as f32 / 2147483648.0),
            _ => Err("Формат мікрофона не підтримується".into()),
        }?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self { stream, writer, error })
    }
    pub fn finish(self) -> Result<(),String> {
        drop(self.stream);
        if let Some(w) = self.writer.lock().map_err(|e| e.to_string())?.take() { w.finalize().map_err(|e| e.to_string())?; }
        if let Some(e) = self.error.lock().map_err(|e| e.to_string())?.take() { Err(e) } else { Ok(()) }
    }
}

pub fn devices() -> String {
    let mut lines = vec!["0 — системний мікрофон".to_string()];
    if let Ok(devices) = cpal::default_host().input_devices() { for (i,d) in devices.enumerate() { lines.push(format!("{} — {}",i+1,d.name().unwrap_or_default())); } }
    lines.join("\n")
}

#[test]
fn resample_count() { let mut r=Resampler{phase:0,sum:0.0,count:0}; let mut n=0; for _ in 0..48000 { r.push(0.25,48000,|v|{assert!((v-0.25).abs()<0.001); n+=1;}); } assert_eq!(n,16000); }
