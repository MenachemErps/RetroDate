//! Optional second opinion. Recheck tight and padded crops in colour and with the
//! warm ink isolated. Only the ordinary pipeline can award Read.
use crate::{constrain, diag, engine, finder, model::*, stampnet};
use image::{Rgb, RgbImage};
use std::time::Instant;

const WHY: &str =
    "Deep Scan found a different or uncertain reading. Check the stamp before confirming.";

// Stack upright windows so a single 640px finder call sees much larger digits.
// Keep source coordinates for each strip and reject boxes crossing a seam.
fn enlarged(img: &RgbImage, windows: &[SearchWindow]) -> Vec<(Rect, u16, Corner)> {
    let mut tiles = Vec::new();
    let mut height = 0;
    let mut width = 0;
    for win in windows.iter().take(4) {
        let r = win.rect.clamp_to(img.width(), img.height());
        if r.is_empty() {
            continue;
        }
        let crop = engine::upright_crop(img, r, win.rotation);
        let scale = (640.0 / crop.width() as f32).min(240.0 / crop.height() as f32);
        let tile = image::imageops::resize(
            &crop,
            (crop.width() as f32 * scale).round().max(1.) as u32,
            (crop.height() as f32 * scale).round().max(1.) as u32,
            image::imageops::FilterType::Triangle,
        );
        width = width.max(tile.width());
        tiles.push((height, tile, scale, win));
        height += tiles.last().unwrap().1.height() + 8;
    }
    if width == 0 {
        return vec![];
    }
    let mut sheet = RgbImage::from_pixel(width, height, Rgb([114; 3]));
    for (y, tile, _, _) in &tiles {
        image::imageops::replace(&mut sheet, tile, 0, *y as i64);
    }
    let mut boxes = Vec::new();
    for det in finder::detect(&sheet).unwrap_or_default() {
        let r = det.rect;
        for (y, tile, scale, win) in &tiles {
            if r.y < *y || r.bottom() > y + tile.height() || r.right() > tile.width() {
                continue;
            }
            let unscale = |x: u32| (x as f32 / scale).round() as u32;
            let stamp = engine::map_back(
                win.rect,
                win.rotation,
                unscale(r.x),
                unscale(r.y - y),
                unscale(r.w),
                unscale(r.h),
            );
            boxes.push((
                stamp.clamp_to(img.width(), img.height()),
                win.rotation,
                win.corner,
            ));
            break;
        }
    }
    boxes
}

// A warm stamp can cross a background of the same colour. Measure a local
// brightness peak against BOTH sides of each stroke, then slide a date-sized
// rectangle across the strip. Rolling column sums cost one row of memory.
fn peak(crop: &RgbImage, digit: u32) -> Option<(i64, Rect)> {
    let (width, height) = crop.dimensions();
    let w = 6 * digit;
    let h = digit * 6 / 5;
    let offset = digit / 4;
    if digit < 8 || w > width || h > height {
        return None;
    }
    let signal = |x, y| {
        if y < offset || y + offset >= height {
            return 0i64;
        }
        let light = |row| {
            let [r, g, _] = crop.get_pixel(x, row).0.map(i64::from);
            2 * r + g
        };
        let [r, _, b] = crop.get_pixel(x, y).0.map(i64::from);
        let rise = (light(y) - light(y - offset).max(light(y + offset))) / 2;
        (rise.min(r - b) - 24).clamp(0, 90)
    };
    let mut sums = vec![0; width as usize];
    let mut best = (i64::from(w) * i64::from(h), Rect::default());
    for y in 0..height {
        let mut score = 0;
        for x in 0..width {
            let col = &mut sums[x as usize];
            *col += signal(x, y);
            if y >= h {
                *col -= signal(x, y - h);
            }
            score += *col;
            if x >= w {
                score -= sums[(x - w) as usize];
            }
            if x + 1 >= w && y + 1 >= h && score > best.0 {
                best = (score, Rect::new(x + 1 - w, y + 1 - h, w, h));
            }
        }
    }
    (!best.1.is_empty()).then_some(best)
}

fn strongest_peak(
    img: &RgbImage,
    a: &Analysis,
    opts: &EngineOptions,
) -> Option<(Rect, u16, Corner)> {
    let digit = (a.print_rect.w.max(a.print_rect.h) as f32 * opts.digit_height.clamp(0.005, 0.1))
        .round() as u32;
    a.windows
        .iter()
        .filter_map(|win| {
            let crop = engine::upright_crop(img, win.rect, win.rotation);
            let (score, r) = peak(&crop, digit)?;
            let rect = engine::map_back(win.rect, win.rotation, r.x, r.y, r.w, r.h);
            Some((score, (rect, win.rotation, win.corner)))
        })
        .max_by_key(|p| p.0)
        .map(|p| p.1)
}

// Suppress blue and neutral backgrounds. Use two different colour contrasts,
// since yellow dots and red segments do not stand out in the same channels.
fn ink(crop: &RgbImage, yellow: bool) -> RgbImage {
    RgbImage::from_fn(crop.width(), crop.height(), |x, y| {
        let [r, g, b] = crop.get_pixel(x, y).0.map(i32::from);
        let signal = if yellow {
            r.min(g) - b - 50
        } else {
            r - b - 60
        };
        let v = (4 * signal).clamp(0, 255) as u8;
        Rgb([v, v / 2, v / 10])
    })
}

fn views(
    img: &RgbImage,
    rect: Rect,
    rotation: u16,
    corner: Corner,
    opts: &EngineOptions,
) -> Vec<(usize, Reading)> {
    let mut results = vec![];
    let h = rect.w.min(rect.h);
    if h < 5 || rect.w.max(rect.h) < 2 * h {
        return results;
    }
    for margin in [0.24, 0.35, 0.53] {
        let p = (h as f32 * margin).round() as u32;
        let (dx, dy) = if rotation % 180 == 0 {
            (2 * p, p)
        } else {
            (p, 2 * p)
        };
        let x = rect.x.saturating_sub(dx);
        let y = rect.y.saturating_sub(dy);
        let area = Rect::new(x, y, rect.right() + dx - x, rect.bottom() + dy - y);
        let crop = engine::upright_crop(img, area, rotation);
        for (kind, view) in [&crop, &ink(&crop, false), &ink(&crop, true)]
            .into_iter()
            .enumerate()
        {
            let Some((read, constrain::Outcome::Normal)) = stampnet::read_outcome(view, opts)
            else {
                continue;
            };
            let Some(first) = read.dates.first() else {
                continue;
            };
            if read.confidence < 0.35 {
                continue;
            }
            results.push((
                kind,
                Reading {
                    text: read.text,
                    date: Some(first.date.to_string()),
                    order: Some(first.order.to_string()),
                    alternatives: read
                        .dates
                        .iter()
                        .skip(1)
                        .take(3)
                        .map(|d| d.date.to_string())
                        .collect(),
                    confidence: read.confidence,
                    strength: 0.,
                    stamp: rect,
                    rotation,
                    corner,
                },
            ));
        }
    }
    results
}

fn supported(votes: &[(usize, Reading)]) -> Option<Reading> {
    let mut best = None;
    let mut count = 0;
    for (_, r) in votes {
        let mut kinds = [0; 3];
        for (k, other) in votes {
            if r.date == other.date {
                kinds[*k] += 1;
            }
        }
        let total = kinds.iter().sum::<usize>();
        if total >= 3 && kinds.iter().filter(|&&v| v > 0).count() >= 2 && total > count {
            best = Some(r.clone());
            count = total;
        } else if total == count && best.as_ref().is_some_and(|b| b.date != r.date) {
            best = None;
        }
    }
    best
}

// On patterned backgrounds a missing segment can blend into a bright patch.
// Ask for review when the raw crop contains substantial shadow and highlight
// detail and none of the ink views confirms the ordinary reading.
fn mixed_background(crop: &RgbImage) -> bool {
    let mut dark = 0;
    let mut light = 0;
    for px in crop.pixels() {
        let [r, g, b] = px.0.map(u32::from);
        dark += usize::from(r + g + b < 3 * 70);
        light += usize::from(r + g + b > 3 * 170);
    }
    dark.min(light) > crop.pixels().len() / 5
}

pub fn refine(img: &RgbImage, a: &mut Analysis, opts: &EngineOptions) {
    if !stampnet::available() || opts.spot_mode == SpotMode::Only {
        return;
    }
    let start = Instant::now();
    let mut boxes = Vec::new();
    if let Some(r) = &a.best {
        boxes.push((r.stamp, r.rotation, r.corner));
    }
    let weak = a
        .best
        .as_ref()
        .is_none_or(|r| r.date.is_none() || r.confidence < 0.35);
    let peak = if weak {
        strongest_peak(img, a, opts)
    } else {
        None
    };
    boxes.extend(peak);
    if a.status != Status::Ok {
        boxes.extend(enlarged(img, &a.windows));
    }
    let mut confirmed = false;
    for (rect, rot, corner) in boxes.into_iter().take(4) {
        let votes = views(img, rect, rot, corner, opts);
        diag::note(diag::DETAIL, || {
            format!(
                "Deep Scan {:?}: {:?}",
                rect,
                votes
                    .iter()
                    .map(|(k, r)| (*k, &r.text, r.confidence))
                    .collect::<Vec<_>>()
            )
        });
        let original = a.best.as_ref().and_then(|b| b.date.clone());
        confirmed |= votes.iter().any(|(_, r)| r.date == original);
        let winner = supported(&votes).or_else(|| {
            // On a warm background both colour masks may erase digits. Require
            // two strong matching reads, no strong dissent and a separate peak location.
            if peak != Some((rect, rot, corner)) {
                return None;
            }
            let mut raw = votes
                .iter()
                .filter(|(k, r)| *k == 0 && r.confidence >= 0.65);
            let first = &raw.next()?.1;
            let second = &raw.next()?.1;
            (second.date == first.date && raw.all(|(_, r)| r.date == first.date))
                .then(|| first.clone())
        });
        let obscured = a.status == Status::Ok
            && !votes.iter().any(|(k, r)| *k != 0 && r.date == original)
            && (!confirmed
                || a.best.as_ref().is_some_and(|b| b.confidence < 0.7)
                || mixed_background(&engine::upright_crop(img, rect, rot)));
        let conflict = votes
            .iter()
            .any(|(_, r)| r.date != original && r.confidence >= opts.accept_confidence);
        if let Some(r) = winner.filter(|r| {
            r.date != original
                && (original.is_none()
                    || !confirmed
                    || a.best.as_ref().is_some_and(|b| b.stamp == rect))
        }) {
            a.candidates.insert(0, r.clone());
            a.candidates.truncate(6);
            a.best = Some(r);
        } else if (!conflict && !obscured) || original.is_none() {
            continue;
        }
        confirmed |= a.best.as_ref().is_some_and(|b| b.date != original);
        a.status = Status::Check;
        if let Some(b) = a.best.as_mut() {
            b.strength = 0.;
            diag::set_verdict(Some((WHY.into(), diag::reading_key(&b.text, b.stamp))));
        }
        break;
    }
    // A very weak suggestion that none of the new views supports remains
    // available in candidates, but don't prefill it as the date.
    if !confirmed && a.status == Status::Check {
        if let Some(b) = a
            .best
            .as_mut()
            .filter(|b| b.date.is_some() && b.confidence < 0.25)
        {
            b.date = None;
            b.order = None;
            b.alternatives.clear();
            diag::set_verdict(Some((WHY.into(), diag::reading_key(&b.text, b.stamp))));
        }
    }
    a.elapsed_ms += start.elapsed().as_millis() as u64;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vote(kind: usize, date: &str) -> (usize, Reading) {
        (
            kind,
            Reading {
                text: String::new(),
                date: Some(date.to_string()),
                order: None,
                alternatives: vec![],
                confidence: 0.9,
                strength: 0.,
                corner: Corner::Custom,
                stamp: Rect::new(0, 0, 180, 30),
                rotation: 0,
            },
        )
    }

    #[test]
    fn a_single_filter_or_a_tie_cannot_replace_the_original() {
        let mut votes = vec![vote(0, "2000-02-19"); 3];
        assert!(supported(&votes).is_none());
        votes.extend([
            vote(1, "2000-02-18"),
            vote(1, "2000-02-18"),
            vote(2, "2000-02-18"),
        ]);
        assert_eq!(
            supported(&votes).unwrap().date.as_deref(),
            Some("2000-02-18")
        );
        votes[0].0 = 1;
        assert!(supported(&votes).is_none());
    }

    #[test]
    fn contrast_ignores_a_plain_warm_edge_but_finds_bright_marks() {
        let mut img = RgbImage::from_fn(200, 80, |x, _| {
            if x < 100 {
                Rgb([20, 10, 5])
            } else {
                Rgb([160, 65, 10])
            }
        });
        assert!(peak(&img, 20).is_none());
        for y in [30, 40, 50] {
            for x in 60..160 {
                img.put_pixel(x, y, Rgb([255, 180, 10]));
            }
        }
        let (_, r) = peak(&img, 20).unwrap();
        assert!(r.x <= 60 && r.right() >= 160 && r.y <= 30 && r.bottom() > 50);
        assert!(peak(&img, 100).is_none());
    }
}
