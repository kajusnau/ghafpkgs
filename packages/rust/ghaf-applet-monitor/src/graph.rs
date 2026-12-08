/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use cosmic::iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use cosmic::iced::{Color, Point, Rectangle, Size, mouse};
use cosmic::{Renderer, Theme};

const LINE_WIDTH: f32 = 1.5;
const FILL_ALPHA: f32 = 0.2;
const GRID_LINES: u8 = 5;
pub const DONUT_SIZE: f32 = 72.0;
const RING_WIDTH: f32 = 9.0;

pub type ThemeColor = fn(&Theme) -> Color;

pub struct Line {
    pub points: Vec<(Instant, f32)>,
    pub color: ThemeColor,
}

/// Lines over the `span` before `end`, scaled so that `top` reaches the upper edge.
pub struct Plot {
    pub lines: Vec<Line>,
    pub top: f32,
    pub end: Instant,
    pub span: Duration,
    pub grid: ThemeColor,
}

impl<M> canvas::Program<M, Theme, Renderer> for Plot {
    type State = ();

    fn draw(
        &self,
        (): &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let (w, h) = (bounds.width, bounds.height);
        // Makes redraws cover the whole graph, not just the outlines of its shapes.
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::TRANSPARENT);
        for i in 0..GRID_LINES {
            let y = (h - 1.0) * f32::from(i) / f32::from(GRID_LINES - 1);
            frame.fill_rectangle(
                Point::new(0.0, y.round()),
                Size::new(w, 1.0),
                (self.grid)(theme),
            );
        }
        let span = self.span.as_secs_f32();
        for line in &self.lines {
            let points: Vec<Point> = line
                .points
                .iter()
                .map(|(at, v)| {
                    let age = self.end.saturating_duration_since(*at).as_secs_f32();
                    Point::new(
                        w * (1.0 - age / span),
                        h - 1.0 - (h - 2.0) * (v / self.top).clamp(0.0, 1.0),
                    )
                })
                .collect();
            let (Some(first), Some(last)) = (points.first(), points.last()) else {
                continue;
            };
            let color = (line.color)(theme);
            let area = Path::new(|b| {
                curve(b, &points);
                b.line_to(Point::new(last.x, h));
                b.line_to(Point::new(first.x, h));
                b.close();
            });
            frame.fill(&area, color.scale_alpha(FILL_ALPHA));
            frame.stroke(
                &Path::new(|b| curve(b, &points)),
                Stroke::default().with_color(color).with_width(LINE_WIDTH),
            );
        }
        vec![frame.into_geometry()]
    }
}

fn curve(b: &mut canvas::path::Builder, points: &[Point]) {
    let m = tangents(points);
    b.move_to(points[0]);
    for (p, m) in points.windows(2).zip(m.windows(2)) {
        let d = (p[1].x - p[0].x) / 3.0;
        b.bezier_curve_to(
            Point::new(p[0].x + d, p[0].y + m[0] * d),
            Point::new(p[1].x - d, p[1].y - m[1] * d),
            p[1],
        );
    }
}

/// Monotone cubic tangents: the curve never overshoots a sample.
fn tangents(points: &[Point]) -> Vec<f32> {
    let slopes: Vec<f32> = points
        .windows(2)
        .map(|p| (p[1].y - p[0].y) / (p[1].x - p[0].x).max(f32::EPSILON))
        .collect();
    let mut m = vec![0.0; points.len()];
    for (m, s) in m.iter_mut().skip(1).zip(slopes.windows(2)) {
        if s[0] * s[1] > 0.0 {
            *m = 2.0 * s[0] * s[1] / (s[0] + s[1]);
        }
    }
    m
}

/// A ring as SVG: `share` of it in one colour clockwise from the top, the rest in the other.
// Redraws clip the soft edges of shapes on a canvas, but not those of images.
pub fn donut(share: f32, used: Color, free: Color) -> Vec<u8> {
    let radius = (DONUT_SIZE - RING_WIDTH) / 2.0 - 1.0;
    let length = TAU * radius;
    let arc = |from: f32, share: f32, color: Color| {
        let [r, g, b, _] = color.into_rgba8();
        format!(
            r#"<circle cx="{c}" cy="{c}" r="{radius}" fill="none" stroke="rgb({r},{g},{b})" stroke-opacity="{}" stroke-width="{RING_WIDTH}" stroke-dasharray="{} {length}" transform="rotate({} {c} {c})"/>"#,
            color.a,
            share * length,
            from * 360.0 - 90.0,
            c = DONUT_SIZE / 2.0,
        )
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {DONUT_SIZE} {DONUT_SIZE}">{}{}</svg>"#,
        arc(share, 1.0 - share, free),
        arc(0.0, share, used),
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tangents_are_flat_at_peaks_and_ends() {
        let p = |x, y| Point::new(x, y);
        let m = tangents(&[p(0.0, 0.0), p(1.0, 1.0), p(2.0, 2.0), p(3.0, 0.0)]);
        assert_eq!(m, [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(tangents(&[p(0.0, 0.0)]), [0.0]);
    }
}
