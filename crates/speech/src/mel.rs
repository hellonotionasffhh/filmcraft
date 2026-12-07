//! Log-mel spectrogram front end (Whisper's), computed from the published recipe:
//! 16 kHz audio, 400-sample periodic Hann window, hop 160 (100 frames/s), reflect padding of
//! 200 samples at both ends (centred frames), power spectrum, Slaney-style mel filterbank with
//! Slaney area normalisation (0–8 kHz), `log10(max(x, 1e-10))`, floor at `max − 8`, then
//! `(x + 4) / 4`. The last STFT frame is dropped, so `n` samples give `n / 160` frames.
//!
//! The filterbank is computed here, not loaded from a file.

/// FFT size (25 ms).
pub const N_FFT: usize = 400;
/// Hop length (10 ms).
pub const HOP: usize = 160;
/// Frequency bins of the one-sided spectrum.
pub const N_BINS: usize = N_FFT / 2 + 1;

fn hz_to_mel(f: f64) -> f64 {
    // Slaney: linear below 1 kHz, logarithmic above
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = min_log_hz / f_sp;
    let logstep = (6.4f64).ln() / 27.0;
    if f >= min_log_hz { min_log_mel + (f / min_log_hz).ln() / logstep } else { f / f_sp }
}

fn mel_to_hz(m: f64) -> f64 {
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = min_log_hz / f_sp;
    let logstep = (6.4f64).ln() / 27.0;
    if m >= min_log_mel { min_log_hz * (logstep * (m - min_log_mel)).exp() } else { f_sp * m }
}

/// Mel filterbank, `n_mels × N_BINS` row-major, for 16 kHz audio and a 400-point FFT.
pub fn mel_filters(n_mels: usize) -> Vec<f32> {
    let sr = 16_000.0;
    let fftfreqs: Vec<f64> = (0..N_BINS).map(|i| i as f64 * sr / N_FFT as f64).collect();
    let (lo, hi) = (hz_to_mel(0.0), hz_to_mel(sr / 2.0));
    let mel_f: Vec<f64> = (0..n_mels + 2).map(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (n_mels + 1) as f64)).collect();
    let mut w = vec![0f32; n_mels * N_BINS];
    for m in 0..n_mels {
        let enorm = 2.0 / (mel_f[m + 2] - mel_f[m]);
        for (k, &f) in fftfreqs.iter().enumerate() {
            let lower = (f - mel_f[m]) / (mel_f[m + 1] - mel_f[m]);
            let upper = (mel_f[m + 2] - f) / (mel_f[m + 2] - mel_f[m + 1]);
            w[m * N_BINS + k] = (lower.min(upper).max(0.0) * enorm) as f32;
        }
    }
    w
}

/// An exact 400-point transform (no zero-padding or frequency-grid change), split into 25
/// radix-2 FFTs of length 16 and a bounded 25-way combination for the real spectrum.
struct Spectrum {
    window: [f32; N_FFT],
    roots: [(f32, f32); N_FFT],
}

impl Spectrum {
    const INNER: usize = 16;
    const OUTER: usize = N_FFT / Self::INNER;

    fn new() -> Self {
        let angle = |i: usize| std::f64::consts::TAU * i as f64 / N_FFT as f64;
        Self {
            window: std::array::from_fn(|i| (0.5 - 0.5 * angle(i).cos()) as f32),
            roots: std::array::from_fn(|i| ((angle(i).cos()) as f32, (-angle(i).sin()) as f32)),
        }
    }

    fn frame(&self, audio: &[f32], f: usize) -> [f32; N_BINS] {
        let n = audio.len();
        // numpy "reflect": the edge sample is not repeated.
        let at = |i: isize| -> f32 {
            if n <= 1 {
                return audio.first().copied().unwrap_or(0.0);
            }
            let p = 2 * (n as isize - 1);
            let j = i.rem_euclid(p);
            audio[if j < n as isize { j } else { p - j } as usize]
        };
        let start = (f * HOP) as isize - (N_FFT / 2) as isize;
        let mut partial = [[(0.0f32, 0.0f32); Self::INNER]; Self::OUTER];
        for (residue, values) in partial.iter_mut().enumerate() {
            for i in 0..Self::INNER {
                let src = i * Self::OUTER + residue;
                let reverse = i.reverse_bits() >> (usize::BITS - 4);
                values[reverse] = (at(start + src as isize) * self.window[src], 0.0);
            }
            for len in [2, 4, 8, Self::INNER] {
                let step = N_FFT / len;
                for pair in values.chunks_exact_mut(len) {
                    let (head, tail) = pair.split_at_mut(len / 2);
                    for (k, (a, b)) in head.iter_mut().zip(tail).enumerate() {
                        let (c, s) = self.roots[k * step];
                        let (x, y) = (b.0 * c - b.1 * s, b.0 * s + b.1 * c);
                        *b = (a.0 - x, a.1 - y);
                        *a = (a.0 + x, a.1 + y);
                    }
                }
            }
        }
        std::array::from_fn(|bin| {
            let (mut re, mut im) = (0.0, 0.0);
            for (residue, values) in partial.iter().enumerate() {
                let (a, b) = values[bin % Self::INNER];
                let (c, s) = self.roots[(bin * residue) % N_FFT];
                re += a * c - b * s;
                im += a * s + b * c;
            }
            re * re + im * im
        })
    }
}

/// Power spectrum frames (`frames × N_BINS`) of `audio`, Whisper framing (see module docs).
pub fn power_spectrum(audio: &[f32]) -> (usize, Vec<f32>) {
    use rayon::prelude::*;
    let frames = audio.len() / HOP;
    let spectrum = Spectrum::new();
    let mut out = vec![0f32; frames * N_BINS];
    out.par_chunks_mut(N_BINS).enumerate().for_each(|(f, row)| row.copy_from_slice(&spectrum.frame(audio, f)));
    (frames, out)
}

/// Mel energies `n_mels × frames` (row-major by mel band, like Whisper's input) before the log.
pub fn mel_energies(audio: &[f32], n_mels: usize) -> (usize, Vec<f32>) {
    use rayon::prelude::*;
    let frames = audio.len() / HOP;
    if frames == 0 || n_mels == 0 {
        return (frames, Vec::new());
    }
    let filters = mel_filters(n_mels);
    let active: Vec<_> = filters.chunks_exact(N_BINS).map(|band| {
        let first = band.iter().position(|&x| x > 0.0).unwrap_or(0);
        let end = band.iter().rposition(|&x| x > 0.0).map_or(first, |i| i + 1);
        (first..end, &band[first..end])
    }).collect();
    // Fold each frame directly through the nonzero filter bins. Raw spectra for the whole
    // recording used to remain in memory until the second pass finished.
    let spectrum = Spectrum::new();
    let mut interleaved = vec![0f32; n_mels * frames];
    interleaved.par_chunks_exact_mut(n_mels).enumerate().for_each(|(f, row)| {
        let power = spectrum.frame(audio, f);
        for (v, (bins, weights)) in row.iter_mut().zip(&active) {
            *v = weights.iter().zip(&power[bins.clone()]).map(|(a, b)| a * b).sum();
        }
    });
    let mut out = vec![0f32; interleaved.len()];
    out.par_chunks_exact_mut(frames).enumerate().for_each(|(m, band)| {
        for (f, v) in band.iter_mut().enumerate() {
            *v = interleaved[f * n_mels + m];
        }
    });
    (frames, out)
}

/// Whisper's normalised log-mel spectrogram, `n_mels × frames` row-major.
pub fn log_mel(audio: &[f32], n_mels: usize) -> (usize, Vec<f32>) {
    let (frames, mut m) = mel_energies(audio, n_mels);
    for v in &mut m {
        *v = v.max(1e-10).log10();
    }
    let max = m.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    for v in &mut m {
        *v = (v.max(max - 8.0) + 4.0) / 4.0;
    }
    (frames, m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filterbank_shape_and_coverage() {
        let w = mel_filters(80);
        assert_eq!(w.len(), 80 * N_BINS);
        // every band has weight, nothing is negative
        for m in 0..80 {
            let row = &w[m * N_BINS..(m + 1) * N_BINS];
            assert!(row.iter().all(|v| *v >= 0.0));
            assert!(row.iter().sum::<f32>() > 0.0, "band {m}");
        }
        // Slaney scale is linear below 1 kHz
        assert!((hz_to_mel(500.0) - 7.5).abs() < 1e-9);
        assert!((mel_to_hz(hz_to_mel(3000.0)) - 3000.0).abs() < 1e-6);
    }

    #[test]
    fn split_fft_matches_direct_dft_on_the_original_bin_grid() {
        let audio: Vec<_> = (0..1600).map(|i| {
            let x = i as f32;
            (x * 0.173).sin() + (x * 0.31).cos() * 0.8 + ((i * 27) % 31) as f32 * 0.003
        }).collect();
        let spectrum = Spectrum::new();
        let f = 3;
        let powers = spectrum.frame(&audio, f);
        let base = f * HOP - N_FFT / 2;
        for (k, power) in powers.into_iter().enumerate() {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for i in 0..N_FFT {
                let phase = std::f64::consts::TAU * ((k * i) % N_FFT) as f64 / N_FFT as f64;
                let x = f64::from(audio[base + i] * spectrum.window[i]);
                re += x * phase.cos();
                im -= x * phase.sin();
            }
            let expected = re * re + im * im;
            assert!((f64::from(power) - expected).abs() < 0.0001 * expected.max(1.0), "bin {k}: {power} != {expected}");
        }
    }

    #[test]
    fn a_tone_lands_in_its_band() {
        let audio: Vec<f32> = (0..16_000).map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 16_000.0).sin()).collect();
        let (frames, m) = log_mel(&audio, 80);
        assert_eq!(frames, 100);
        let f = 50;
        let col: Vec<f32> = (0..80).map(|b| m[b * frames + f]).collect();
        let peak = col.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        let w = mel_filters(80);
        let k = 1000 * N_FFT / 16_000; // bin 25
        let best = (0..80).max_by(|a, b| w[a * N_BINS + k].total_cmp(&w[b * N_BINS + k])).unwrap();
        assert_eq!(peak, best);
    }
}
