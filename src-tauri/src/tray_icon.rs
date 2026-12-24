//! メニューバーのアイコンを描く（electron/tray-icon.ts を写したもの）
//!
//! 画像ファイルを持たず、形を式で書いて塗る。待機中はマイク（テンプレート画像なので
//! メニューバーの明暗に追従する）、録音中は赤い丸。Retina でにじまないよう 32px を
//! 16pt（倍率 2）で出す。Tauri の Image は倍率を渡せないので、tray-icon の Icon を直接作る。
use tray_icon::Icon;

/// 1 画素あたりの分割数。輪郭のギザギザを均す
const SAMPLES: u32 = 4;
/// 描く大きさ（px）。16pt × 2
const SIZE: u32 = 32;

/// 単位正方形（0〜1）の中で、その点が図形の内側か
type Shape = fn(f64, f64) -> bool;

/// 角の丸い長方形の内側か
fn in_rounded_box(x: f64, y: f64, cx: f64, cy: f64, hw: f64, hh: f64, r: f64) -> bool {
    let dx = ((x - cx).abs() - (hw - r)).max(0.0);
    let dy = ((y - cy).abs() - (hh - r)).max(0.0);
    dx.hypot(dy) <= r
}

/// マイク（待機中）。頭・受け皿の弧・支柱・台座。線の太さは Electron 版と同じ
/// （16px のときに 1 画素を割らない）
fn mic(x: f64, y: f64) -> bool {
    if in_rounded_box(x, y, 0.5, 0.315, 0.125, 0.185, 0.125) {
        return true;
    }
    // 受け皿の弧。下半分だけ描く
    if y >= 0.43 && ((x - 0.5).hypot(y - 0.43) - 0.285).abs() <= 0.055 {
        return true;
    }
    if (x - 0.5).abs() <= 0.05 && (0.72..=0.85).contains(&y) {
        return true;
    }
    in_rounded_box(x, y, 0.5, 0.875, 0.175, 0.042, 0.042)
}

/// 録音中は塗りつぶした丸
fn dot(x: f64, y: f64) -> bool {
    (x - 0.5).hypot(y - 0.5) <= 0.30
}

/// RGBA（アルファは乗算しない）のビットマップ
fn bitmap(size: u32, shape: Shape, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = (px as f64 + (sx as f64 + 0.5) / SAMPLES as f64) / size as f64;
                    let y = (py as f64 + (sy as f64 + 0.5) / SAMPLES as f64) / size as f64;
                    if shape(x, y) {
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            let i = ((py * size + px) * 4) as usize;
            out[i..i + 3].copy_from_slice(&rgb);
            out[i + 3] = (hits * 255 / (SAMPLES * SAMPLES)) as u8;
        }
    }
    out
}

fn icon(shape: Shape, rgb: [u8; 3]) -> Icon {
    Icon::from_rgba_with_scale(bitmap(SIZE, shape, rgb), SIZE, SIZE, 2.0).expect("アイコンの大きさは固定")
}

/// 待機中のアイコン（テンプレートとして出す）
pub fn idle() -> Icon {
    icon(mic, [0, 0, 0])
}

/// 録音中のアイコン（色で伝えたいのでテンプレートにしない）
pub fn recording() -> Icon {
    icon(dot, [255, 59, 48])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 丸は真ん中が塗られ四隅は透明() {
        let b = bitmap(SIZE, dot, [255, 59, 48]);
        let at = |x: u32, y: u32| b[((y * SIZE + x) * 4 + 3) as usize];
        assert_eq!(at(16, 16), 255);
        assert_eq!(at(0, 0), 0);
        assert_eq!(at(31, 31), 0);
    }
}
