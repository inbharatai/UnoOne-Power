//! CPU-only geometry of compact chromatic regions. No OCR or semantic labels.
use std::fmt::Write;

const MAX_INPUT: usize = 32 * 1024 * 1024;
const GRID: usize = 768;
const MAX_REGIONS: usize = 40;
const COLORS: [&str; 12] = [
    "", "red", "orange", "gold", "yellow", "green", "mint", "cyan", "blue", "violet", "pink",
    "coral",
];

// Coarse hue bins. Exclude transparent, low-chroma and dim pixels, including shadows.
fn class(pixel: &[u8]) -> u8 {
    if pixel.get(3).copied().unwrap_or(255) < 224 {
        return 0;
    }
    let (r, g, b) = (pixel[0] as i32, pixel[1] as i32, pixel[2] as i32);
    let peak = r.max(g).max(b);
    let delta = peak - r.min(g).min(b);
    if peak < 100 || delta < 48 || delta * 100 < peak * 32 {
        return 0;
    }
    let hue = if peak == r {
        (360 + 60 * (g - b) / delta) % 360
    } else if peak == g {
        120 + 60 * (b - r) / delta
    } else {
        240 + 60 * (r - g) / delta
    };
    match hue {
        0..=12 | 353..=359 => 1,
        13..=35 => 2,
        36..=49 => 3,
        50..=76 => 4,
        77..=145 => 5,
        146..=169 => 6,
        170..=195 => 7,
        196..=252 => 8,
        253..=291 => 9,
        292..=337 => 10,
        _ => 11,
    }
}

#[derive(Clone, Copy)]
struct Region {
    color: u8,
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}
impl Region {
    fn w(&self) -> usize {
        self.right - self.left
    }
    fn h(&self) -> usize {
        self.bottom - self.top
    }
    fn x2(&self) -> usize {
        self.left + self.right
    }
    fn y2(&self) -> usize {
        self.top + self.bottom
    }
    fn area(&self) -> usize {
        self.w() * self.h()
    }
    fn conflicts(&self, other: &Self) -> bool {
        let w = self
            .right
            .min(other.right)
            .saturating_sub(self.left.max(other.left));
        let h = self
            .bottom
            .min(other.bottom)
            .saturating_sub(self.top.max(other.top));
        w * h * 4 > self.area().min(other.area())
    }
}

#[derive(Clone, Copy)]
struct Mark {
    bounds: Region,
    shape: &'static str,
    hollow: bool,
}

// Inspect the silhouette, not just its box. The row spans of a thin frame
// should trace the same envelope as the solid. Require a clear central patch.
fn mark(b: Region, count: usize, cells: &[u8], stride: usize) -> Option<Mark> {
    let d = b.w().min(b.h());
    if d < 12
        || b.w().max(b.h()) > d + d / 10
        || b.left == 0
        || b.top == 0
        || b.right == stride - 2
        || b.bottom == cells.len() / stride - 2
    {
        return None;
    }
    let center = (b.y2() / 2 + 1) * stride + b.x2() / 2 + 1;
    let hollow = cells[center] == 0;
    let mut envelope = 0;
    let mut error = [0usize; 3];
    let mut occupied = 0;
    let mut fringe = 0;
    for y in b.top..b.bottom {
        let start = (y + 1) * stride + b.left + 1;
        let row = &cells[start..start + b.w()];
        let l = row.iter().position(|&c| c == b.color)?;
        let r = row.iter().rposition(|&c| c == b.color)?;
        let span = r + 1 - l;
        envelope += span;
        if (l + r + 1).abs_diff(b.w()) > 3 {
            return None;
        }
        for (x, &c) in row.iter().enumerate() {
            if c != 0 && c != b.color {
                // Allow only one hue-bin of antialiasing on the outer silhouette.
                // No mixed interior, overlapping controls, or multicolored rim.
                let gap = c.abs_diff(b.color);
                let at = start + x;
                fringe += 1;
                if hollow
                    || !matches!(gap, 1 | 10)
                    || fringe * 40 > count
                    || ![at - 1, at + 1, at - stride, at + stride]
                        .iter()
                        .any(|&j| cells[j] == 0)
                {
                    return None;
                }
            }
            occupied += usize::from(c == b.color);
            if (2 * x + 1).abs_diff(b.w()) <= d / 3
                && (2 * y + 1).abs_diff(b.y2()) <= d / 3
                && c != if hollow { 0 } else { b.color }
            {
                return None;
            }
        }
        let v = (2 * y + 1).abs_diff(b.y2()) as f64 / b.h() as f64;
        for (i, ratio) in [1., (1. - v * v).sqrt(), 1. - v].iter().enumerate() {
            error[i] += span.abs_diff((ratio * b.w() as f64).round() as usize);
        }
    }
    if occupied != count
        || (hollow && count * 2 > envelope)
        || (!hollow && count * 100 < 96 * envelope)
    {
        return None;
    }
    // An open U or pair of rails has a convincing horizontal span but
    // no enclosure above or below the central sample.
    if hollow {
        for x in b.left + d / 3..b.right - d / 3 {
            let painted = |y: usize| cells[(y + 1) * stride + x + 1] == b.color;
            if !(b.top..b.y2() / 2).any(painted) || !(b.y2() / 2..b.bottom).any(painted) {
                return None;
            }
        }
    }
    let i = (0..3).min_by_key(|&i| error[i])?;
    if error[i] * 10 > b.area() {
        return None;
    }
    Some(Mark {
        bounds: b,
        shape: ["square", "disk", "diamond"][i],
        hollow,
    })
}

fn similar(a: &Mark, b: &Mark) -> bool {
    let (p, q) = (a.bounds, b.bounds);
    a.shape == b.shape
        && p.w().abs_diff(q.w()).max(p.h().abs_diff(q.h())) <= 3.max(p.w().min(q.w()) / 10)
}

fn point(b: Region, w: usize, h: usize) -> String {
    format!(
        "x_pct={:.1} y_pct={:.1}",
        50. * b.x2() as f64 / w as f64,
        50. * b.y2() as f64 / h as f64
    )
}

// Cluster each axis independently. Reject irregular pitch and missing rows,
// rather than interpolating speculative targets in gaps.
fn axis(mut coords: Vec<usize>, diameter: usize) -> Option<Vec<usize>> {
    coords.sort_unstable();
    let mut centers = vec![];
    let mut rest = coords.as_slice();
    while let Some(&first) = rest.first() {
        let n = rest
            .iter()
            .take_while(|&&v| v - first <= diameter / 3)
            .count();
        centers.push(rest[n / 2]);
        rest = &rest[n..];
    }
    if !(3..=12).contains(&centers.len()) {
        return None;
    }
    let pitch = (centers.last()? - centers[0]) / (centers.len() - 1);
    if pitch < diameter * 2
        || pitch > diameter * 6
        || centers
            .windows(2)
            .any(|p| (p[1] - p[0]).abs_diff(pitch) > diameter / 3)
    {
        return None;
    }
    Some(centers)
}

// Non-semantic topology for fully observed rectilinear fields. Never guess a
// missing cell or collapse equal alternatives. Components are orthogonal only.
fn clusters(cells: &[Region], cols: usize) -> Vec<(usize, usize)> {
    let mut seen = vec![false; cells.len()];
    let mut groups = Vec::new();
    for seed in 0..cells.len() {
        if seen[seed] {
            continue;
        }
        seen[seed] = true;
        let mut todo = vec![seed];
        let mut count = 0;
        while let Some(i) = todo.pop() {
            count += 1;
            for j in [
                i.checked_sub(cols),
                Some(i + cols),
                if i % cols > 0 { Some(i - 1) } else { None },
                if i % cols + 1 < cols {
                    Some(i + 1)
                } else {
                    None
                },
            ]
            .into_iter()
            .flatten()
            {
                if j < cells.len() && !seen[j] && cells[j].color == cells[seed].color {
                    seen[j] = true;
                    todo.push(j)
                }
            }
        }
        if count >= 2 {
            groups.push((count, seed))
        }
    }
    groups.sort_by_key(|&(n, _)| std::cmp::Reverse(n));
    groups
}

fn field(group: &[Region], w: usize, h: usize) -> Option<String> {
    let xs = axis(group.iter().map(Region::x2).collect(), group[0].w())?;
    let ys = axis(group.iter().map(Region::y2).collect(), group[0].h())?;
    if xs.len() * ys.len() != group.len() {
        return None;
    }
    let mut bins = [0usize; 12];
    let mut rows = String::new();
    let mut cells = Vec::new();
    for y in &ys {
        rows.push('\n');
        for x in &xs {
            let b = group
                .iter()
                .find(|b| b.x2().abs_diff(*x) <= b.w() / 2 && b.y2().abs_diff(*y) <= b.h() / 2)?;
            if cells
                .iter()
                .any(|c: &Region| c.x2() == b.x2() && c.y2() == b.y2())
            {
                return None;
            }
            cells.push(*b);
            bins[b.color as usize] += 1;
            rows.push_str(&format!("{:X}", b.color));
        }
    }
    let mut s = format!(
        "Regular field: {} rows x {} columns; possible board, not proof of active state. Approx % from upper left. ",
        ys.len(), xs.len()
    );
    if bins.contains(&(group.len() - 1)) {
        let b = *group.iter().find(|b| bins[b.color as usize] == 1)?;
        write!(
            s,
            "Only if seeking a color outlier: {} {}. ",
            COLORS[b.color as usize],
            point(b, w, h)
        )
        .ok()?;
    }
    let components = clusters(&cells, xs.len());
    if !components.is_empty() && bins.iter().filter(|n| **n > 0).count() > 1 {
        s.push_str("Orthogonal color groups (size, sample center; not a move): ");
        for &(n, i) in components.iter().take(4) {
            let b = cells[i];
            write!(
                s,
                "{} x{} {}; ",
                COLORS[b.color as usize],
                n,
                point(b, w, h)
            )
            .ok()?;
        }
    }
    for (label, axis, extent) in [("x", xs, w), ("y", ys, h)] {
        write!(s, "{label}_pct:").ok()?;
        for c in axis {
            write!(s, " {:.1}", 50. * c as f64 / extent as f64).ok()?;
        }
        s.push_str("; ");
    }
    for (i, &count) in bins.iter().enumerate() {
        if count > 0 {
            write!(s, "{i:X}={} ", COLORS[i]).ok()?;
        }
    }
    s.push_str(&rows);
    Some(s)
}

fn evidence(marks: &[Mark], w: usize, h: usize) -> Option<String> {
    let mut parts = vec![];
    let mut largest = (0, "");
    let mut seen = Vec::new();
    for seed in marks.iter().filter(|a| !a.hollow) {
        let key = (seed.shape, seed.bounds.w(), seed.bounds.h());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let group: Vec<_> = marks
            .iter()
            .filter(|b| !b.hollow && similar(seed, b))
            .map(|b| b.bounds)
            .collect();
        if group.len() >= 6 {
            let spread = |f: fn(&Region) -> usize| {
                group.iter().map(f).max().unwrap() - group.iter().map(f).min().unwrap()
            };
            if group.len() > largest.0
                && spread(Region::x2) >= seed.bounds.w() * 4
                && spread(Region::y2) >= seed.bounds.h() * 4
            {
                largest = (group.len(), seed.shape);
            }
        }
        if group.len() >= 9 {
            // A stray same-size icon outside the lattice lacks neighbors
            // along one or both axes. Never fill a missing cell.
            let aligned: Vec<_> = group
                .iter()
                .copied()
                .filter(|a| {
                    let count = |f: fn(&Region) -> usize| {
                        group
                            .iter()
                            .filter(|b| f(a).abs_diff(f(b)) <= a.w() / 3)
                            .take(2)
                            .count()
                    };
                    count(Region::x2) == 2 && count(Region::y2) == 2
                })
                .collect();
            if aligned.len() >= 9 {
                if let Some(layout) = field(&aligned, w, h) {
                    parts.push(layout);
                    break;
                }
            }
        }
    }
    if parts.is_empty() && largest.0 > 0 {
        parts.push(format!("{} similar solid {} marks spread over both axes. Possible board or icon group; activity unknown, no reliable grid.",largest.0,largest.1));
    }
    let fits = |a: &Mark, b: &Mark| {
        a.hollow != b.hollow && a.bounds.color == b.bounds.color && similar(a, b)
    };
    let mut pairs = vec![];
    for a in marks.iter().filter(|a| !a.hollow) {
        let mut frames = marks.iter().filter(|b| fits(a, b));
        if let Some(b) = frames.next() {
            if frames.next().is_none() && marks.iter().filter(|c| fits(b, c)).count() == 1 {
                pairs.push(format!(
                    "{} {} solid {} -> frame {}",
                    COLORS[a.bounds.color as usize],
                    a.shape,
                    point(a.bounds, w, h),
                    point(b.bounds, w, h)
                ));
            }
        }
    }
    if !pairs.is_empty() && marks.len() >= 4 {
        parts.push(format!("Only if matching solids to frames (% from upper left), unique detected shape/hue/size correspondences:\n{}",pairs[..pairs.len().min(4)].join("\n")));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("{}\nAssess the field before searching for Start. Confirm task and overlays independently; re-describe after any change. Geometry only, not action permission.",parts.join("\n")))
}

// Zero padding makes four-neighbor traversal safe even at image boundaries.
fn components(mut cells: Vec<u8>, w: usize, h: usize) -> Option<(Vec<Region>, Option<String>)> {
    let original = cells.clone();
    let mut marks = Vec::new();
    let stride = w + 2;
    let mut regions = Vec::new();
    let mut stack = Vec::new();
    let (mut accepted, mut fragments) = (0, 0);
    for i in 0..cells.len() {
        let color = cells[i];
        if color == 0 {
            continue;
        }
        let mut region = Region {
            color,
            left: w,
            top: h,
            right: 0,
            bottom: 0,
        };
        cells[i] = 0;
        stack.push(i);
        let mut count = 0;
        while let Some(p) = stack.pop() {
            count += 1;
            let (x, y) = (p % stride - 1, p / stride - 1);
            region.left = region.left.min(x);
            region.top = region.top.min(y);
            region.right = region.right.max(x + 1);
            region.bottom = region.bottom.max(y + 1);
            for n in [p - 1, p + 1, p - stride, p + stride] {
                if cells[n] == color {
                    cells[n] = 0;
                    stack.push(n);
                }
            }
        }
        let (rw, rh) = (region.w(), region.h());
        if region.area() > w * h / 5 {
            continue;
        } // broad background or panel
        if let Some(m) = mark(region, count, &original, stride) {
            if marks.len() == 160 {
                return None;
            }
            marks.push(m);
        }
        if rw.min(rh) < 5
            || rw.max(rh) > 5 * rw.min(rh)
            || count < (w * h / 3000).max(24)
            || count * 2 < region.area()
        {
            fragments += count;
            continue;
        }
        if regions.len() == 160 || regions.iter().any(|other| region.conflicts(other)) {
            return None;
        }
        accepted += count;
        regions.push(region);
    }
    let hint = evidence(&marks, w, h);
    if regions.len() < 2
        || regions.len() > MAX_REGIONS
        || accepted < w * h / 500
        || fragments > accepted
    {
        hint.as_ref()?;
        regions.clear();
    }
    Some((regions, hint))
}

/// Approximate bounding boxes in screen percentages from the upper left.
/// Abstains on unsupported PNGs, sparse evidence, ambiguous overlaps or clutter.
pub fn spatial_map(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_INPUT {
        return None;
    }
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_limits(png::Limits {
        bytes: 8 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let (width, height) = (info.width as usize, info.height as usize);
    if width.min(height) < 32
        || width.max(height) > 8192
        || width * height > 12_000_000
        || info.animation_control.is_some()
        || info.trns.is_some()
        || info.bit_depth != png::BitDepth::Eight
    {
        return None;
    }
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return None,
    };
    let scale = width.max(height).max(GRID);
    let (w, h) = (width * GRID / scale, height * GRID / scale);
    if w.min(h) < 32 {
        return None;
    }
    let mut pixels = vec![0; width * height * channels];
    reader.next_frame(&mut pixels).ok()?;
    reader.finish().ok()?;
    let mut cells = vec![0; (w + 2) * (h + 2)];
    for y in 0..h {
        let row = (2 * y + 1) * height / (2 * h) * width;
        for x in 0..w {
            let offset = (row + (2 * x + 1) * width / (2 * w)) * channels;
            cells[(y + 1) * (w + 2) + x + 1] = class(&pixels[offset..offset + channels]);
        }
    }
    let (mut regions, hint) = components(cells, w, h)?;
    if regions.is_empty() {
        return hint;
    }
    regions.sort_by_key(Region::y2);
    let mut result=format!("{} color regions (approx, max {MAX_REGIONS}); % from top left: color(center x,y;WxH). Rows top to bottom, left to right:",regions.len());
    let mut rest = regions.as_mut_slice();
    while let Some(first) = rest.first() {
        let n = rest
            .iter()
            .take_while(|r| r.y2() - first.y2() <= first.h().min(r.h()))
            .count();
        let (row, next) = rest.split_at_mut(n);
        row.sort_by_key(Region::x2);
        result.push('\n');
        for r in row {
            write!(
                result,
                " {}({:.1},{:.1};{:.1}x{:.1})",
                COLORS[r.color as usize],
                50. * r.x2() as f64 / w as f64,
                50. * r.y2() as f64 / h as f64,
                100. * r.w() as f64 / w as f64,
                100. * r.h() as f64 / h as f64
            )
            .ok()?;
        }
        rest = next;
    }
    if let Some(hint) = hint {
        result = format!("{hint}\n{result}");
    }
    Some(result)
}
