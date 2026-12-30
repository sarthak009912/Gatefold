use crate::{controls::*, model::TransitionState, theme::*};
use gpui_kit::*;
use std::time::Instant;

#[derive(Default, Clone, Debug)]
pub struct Lyrics {
    pub text: String,
    pub cues: Vec<(u64, String)>,
}
impl Lyrics {
    pub fn timed(mut cues: Vec<(u64, String)>) -> Self {
        cues.sort_by_key(|c| c.0);
        cues.dedup();
        let text = cues
            .iter()
            .map(|c| c.1.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        Self { text, cues }
    }
    pub fn lrc(input: &str) -> Self {
        let mut cues = vec![];
        for line in input.lines() {
            let mut rest = line.trim();
            let mut times = vec![];
            while let Some((tag, text)) = rest.strip_prefix('[').and_then(|s| s.split_once(']')) {
                rest = text;
                if let Some((m, s)) = tag.split_once(':')
                    && let (Ok(min), Ok(sec)) = (m.parse::<u32>(), s.parse::<f64>())
                    && (0.0..60.0).contains(&sec)
                {
                    times.push(min as u64 * 60000 + (sec * 1000.).round() as u64);
                }
            }
            if !rest.trim().is_empty() {
                cues.extend(times.into_iter().map(|ms| (ms, rest.trim().to_owned())));
            }
        }
        Self::timed(cues)
    }
    pub fn active(&self, ms: u64) -> Option<usize> {
        self.cues
            .partition_point(|(start, _)| *start <= ms)
            .checked_sub(1)
    }
}

pub struct LyricScroll {
    pub scroll: ScrollHandle,
    pub active: Option<usize>,
    offset: TransitionState,
    last: Option<(usize, Size<Pixels>)>,
    moving: bool,
}

impl Default for LyricScroll {
    fn default() -> Self {
        Self {
            scroll: ScrollHandle::new(),
            active: None,
            offset: TransitionState::new([0.]),
            last: None,
            moving: false,
        }
    }
}
impl LyricScroll {
    pub fn follow(&mut self, w: &mut Window, cx: &App) {
        let i = self.active.unwrap_or_default();
        let bounds = self.scroll.bounds();
        let key = (i, bounds.size);
        if self.last != Some(key) {
            // Measure actual wrapped children, including the leading spacer.
            let Some(row) = self.scroll.bounds_for_item(i + 1) else {
                w.request_animation_frame();
                return;
            };
            let y = (0..=i)
                .filter_map(|k| self.scroll.bounds_for_item(k))
                .map(|b| f32::from(b.size.height))
                .sum::<f32>();
            let target = (y + f32::from(row.size.height) * 0.5
                - f32::from(bounds.size.height) * 0.43)
                .clamp(0., f32::from(self.scroll.max_offset().y).max(0.));
            self.offset.reset(
                [f32::from(self.scroll.offset().y)],
                [-target],
                Instant::now(),
                if self.last.is_some() { 340 } else { 0 },
            );
            self.last = Some(key);
            self.moving = true;
        }
        if self.moving {
            let [value] = motion(&mut self.offset, w, cx);
            self.scroll.set_offset(point(px(0.), px(value)));
            self.moving = self.offset.sample(Instant::now()).1;
        }
    }
}
pub fn lyric_lines(
    data: &Lyrics,
    scroll: &mut LyricScroll,
    w: &mut Window,
    cx: &mut App,
    seek: impl Fn(u64, &mut Window, &mut App) + 'static + Clone,
) -> Div {
    let t = cx.theme();
    let size = (f32::from(w.viewport_size().width) * 0.019).clamp(19., 32.);
    let mut list = div()
        .id("lyric-text")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll.scroll);
    if data.cues.is_empty() {
        list = list.child(
            type_line(size - 2., size * 1.6, t.text)
                .font_weight(FontWeight::MEDIUM)
                .child(data.text.clone()),
        );
    } else {
        scroll.follow(w, cx);
        let pad = f32::from(w.viewport_size().height) * 0.37;
        list = list.child(div().h(px(pad)));
        for (i, (ms, line)) in data.cues.iter().enumerate() {
            let current = scroll.active == Some(i);
            let color = if current {
                t.white
            } else if i.abs_diff(scroll.active.unwrap_or(0)) < 2 {
                t.white.opacity(0.65)
            } else {
                t.white.opacity(0.38)
            };
            let at = *ms;
            let jump = seek.clone();
            list = list.child(
                type_line(size, size * 1.32, color)
                    .id(("line", i))
                    .role(Role::Button)
                    .aria_label(line.clone())
                    .py(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(t.white))
                    .child(line.clone())
                    .on_click(move |_, w, cx| jump(at, w, cx)),
            );
        }
        list = list.child(div().h(px(pad)));
    }
    div()
        .relative()
        .flex_1()
        .min_h(px(0.))
        .child(list)
        .child(smooth_scroll("lyrics-wheel", scroll.scroll.clone(), w, cx))
}

#[cfg(test)]
mod tests {
    use super::Lyrics;
    #[test]
    fn cues_follow_seeks_and_repeat_timestamps() {
        let l = Lyrics::lrc("[ar:Sample]\n[00:03.755]Second\n[00:01.20][01:02]First");
        assert_eq!(l.active(1199), None);
        assert_eq!(l.active(62000), Some(2));
        assert_eq!(l.active(3754), Some(0));
        assert_eq!(l.active(3755), Some(1));
        assert_eq!(l.cues[2].1, "First");
    }
}
