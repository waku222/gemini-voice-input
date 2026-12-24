//! マイクの音声（任意のレート・モノラル f32）を Gemini Live 用の 16kHz・16bit に変換する
//!
//! 単純な間引きは折り返し雑音が出るので、rubato の FFT 方式（窓付きの帯域制限）を使う。
//! レートは録音の間変わらないので、同期型（`Fft`）でよい。
//!
//! 停止時は [`To16k::finish`] で、端数とリサンプラの遅延ぶんを吐き出す。
//! これを忘れると語尾が欠ける。
use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

pub const TARGET_RATE: usize = 16_000;
/// 1 回の処理に渡す入力のフレーム数
const CHUNK: usize = 1024;

pub struct To16k {
    rate_in: usize,
    /// rate_in が 16kHz なら None（そのまま通す）
    rs: Option<Fft<f32>>,
    pending: Vec<f32>,
    out_buf: Vec<f32>,
    /// 先頭で捨てるべき遅延（出力のフレーム数）の残り
    skip: usize,
    total_in: usize,
    total_out: usize,
}

impl To16k {
    pub fn new(rate_in: usize) -> Self {
        let rs = (rate_in != TARGET_RATE).then(|| {
            Fft::<f32>::new(rate_in, TARGET_RATE, CHUNK, 1, FixedSync::Input)
                .expect("リサンプラを作れません")
        });
        let (skip, cap) = match &rs {
            Some(r) => (r.output_delay(), r.output_frames_max()),
            None => (0, 0),
        };
        To16k { rate_in, rs, pending: Vec::new(), out_buf: vec![0.0; cap], skip, total_in: 0, total_out: 0 }
    }

    /// モノラル f32 を足し、変換できたぶんを i16 で out に足す
    pub fn push(&mut self, mono: &[f32], out: &mut Vec<i16>) {
        self.total_in += mono.len();
        if self.rs.is_none() {
            out.extend(mono.iter().map(|&s| to_i16(s)));
            self.total_out += mono.len();
            return;
        }
        self.pending.extend_from_slice(mono);
        while self.pending.len() >= self.rs.as_ref().unwrap().input_frames_next() {
            let need = self.rs.as_ref().unwrap().input_frames_next();
            let chunk: Vec<f32> = self.pending.drain(..need).collect();
            self.process(&chunk, None, out);
        }
    }

    /// 停止時に呼ぶ。端数を処理し、遅延ぶんを無音で押し出して、入力の長さに見合うところで切る
    pub fn finish(&mut self, out: &mut Vec<i16>) {
        if self.rs.is_none() {
            return;
        }
        let expected = self.total_in * TARGET_RATE / self.rate_in;
        let rest: Vec<f32> = std::mem::take(&mut self.pending);
        let mut chunk = rest.clone();
        chunk.resize(self.rs.as_ref().unwrap().input_frames_next(), 0.0);
        self.process(&chunk, Some(rest.len()), out);
        // 遅延のぶんは、無音を足して押し出す。回数の上限は、残りを 1 回の出力で割った数に
        // 余裕を足したもの（レビュー C12。以前は 8 回で打ち切り、47,999Hz などで足りなかった）
        let per_round = (self.rs.as_ref().unwrap().output_frames_next()).max(1);
        let rounds = (expected.saturating_sub(self.total_out) + self.skip).div_ceil(per_round) + 2;
        let mut guard = 0;
        while self.total_out < expected && guard < rounds {
            let zeros = vec![0.0; self.rs.as_ref().unwrap().input_frames_next()];
            self.process(&zeros, None, out);
            guard += 1;
        }
        if self.total_out > expected {
            out.truncate(out.len() - (self.total_out - expected));
            self.total_out = expected;
        }
    }

    fn process(&mut self, input: &[f32], partial: Option<usize>, out: &mut Vec<i16>) {
        let rs = self.rs.as_mut().unwrap();
        let frames = input.len();
        let in_adapter = InterleavedSlice::new(input, 1, frames).expect("入力の形");
        let cap = self.out_buf.len();
        let mut out_adapter = InterleavedSlice::new_mut(&mut self.out_buf, 1, cap).expect("出力の形");
        let mut indexing = Indexing::new();
        indexing.partial_len = partial;
        let (_, written) = rs
            .process_into_buffer(&in_adapter, &mut out_adapter, Some(&indexing))
            .expect("リサンプルに失敗");
        let mut produced = &self.out_buf[..written];
        if self.skip > 0 {
            let s = self.skip.min(produced.len());
            produced = &produced[s..];
            self.skip -= s;
        }
        out.extend(produced.iter().map(|&s| to_i16(s)));
        self.total_out += produced.len();
    }
}

fn to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}

/// インターリーブの多チャンネルをモノラルにする（平均）
pub fn downmix(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    data.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect()
}

/// 音量（RMS, 0〜1）。無音の判定に使う
pub fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64 / i16::MAX as f64).powi(2)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: usize, freq: f32, seconds: f32, channels: usize) -> Vec<f32> {
        let n = (rate as f32 * seconds) as usize;
        (0..n)
            .flat_map(|i| {
                let v = 0.5 * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin();
                std::iter::repeat(v).take(channels)
            })
            .collect()
    }

    /// 正の向きのゼロ交差の数から周波数を見積もる
    fn estimate_freq(samples: &[i16], rate: usize) -> f32 {
        let crossings = samples.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
        crossings as f32 * rate as f32 / samples.len() as f32
    }

    /// 小分けに入れて（マイクのコールバックと同じ）、最後に finish する
    fn run(rate: usize, channels: usize, freq: f32, seconds: f32, piece: usize) -> Vec<i16> {
        let input = sine(rate, freq, seconds, channels);
        let mut r = To16k::new(rate);
        let mut out = Vec::new();
        for p in input.chunks(piece * channels) {
            r.push(&downmix(p, channels), &mut out);
        }
        r.finish(&mut out);
        out
    }

    #[test]
    fn 長さと周波数が保たれる() {
        for (rate, channels) in [(48_000, 1), (44_100, 2), (24_000, 1), (16_000, 1)] {
            let out = run(rate, channels, 440.0, 2.0, 512);
            assert_eq!(out.len(), 32_000, "{rate}Hz {channels}ch: 2 秒ぶんの長さ");
            let f = estimate_freq(&out, TARGET_RATE);
            assert!((f - 440.0).abs() < 5.0, "{rate}Hz {channels}ch: 周波数 {f}");
            assert!(rms(&out) > 0.3, "{rate}Hz: 音量が残る");
        }
    }

    #[test]
    fn 語尾が欠けない() {
        // 最後の 0.1 秒にも音が入っているか（finish で吐き出せているか）
        let out = run(48_000, 1, 440.0, 1.0, 480);
        let tail = &out[out.len() - 1_600..];
        assert!(rms(tail) > 0.3, "最後の 0.1 秒の音量 {}", rms(tail));
    }

    #[test]
    fn 半端なレートでも語尾が欠けない() {
        // レビュー C12: 以前は無音での押し出しを 8 回で打ち切っていた
        for rate in [47_999, 22_050, 96_000] {
            let out = run(rate, 1, 440.0, 1.0, 333);
            assert_eq!(out.len(), 16_000, "{rate}Hz");
        }
    }

    #[test]
    fn ナイキストを超える音は落ちる() {
        // 48kHz で 12kHz の音は、16kHz に落とすと帯域外（8kHz 超）。単純な間引きなら 4kHz に折り返して残る
        let out = run(48_000, 1, 12_000.0, 1.0, 480);
        assert!(rms(&out) < 0.01, "帯域外の音が残っている: {}", rms(&out));
    }
}
