use indexer_core::hint_labels;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Rect {
    pub origin: Point,
    pub size: Size,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            origin: Point { x, y },
            size: Size { width, height },
        }
    }

    pub fn right(self) -> f64 {
        self.origin.x + self.size.width
    }

    pub fn bottom(self) -> f64 {
        self.origin.y + self.size.height
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.origin.x.max(other.origin.x);
        let y = self.origin.y.max(other.origin.y);
        let width = self.right().min(other.right()) - x;
        let height = self.bottom().min(other.bottom()) - y;
        (width.is_finite() && height.is_finite() && width > 1.0 && height > 1.0)
            .then(|| Self::new(x, y, width, height))
    }

    pub fn area(self) -> f64 {
        self.size.width * self.size.height
    }

    pub fn local_appkit(self, screen: Self) -> Self {
        Self::new(
            self.origin.x - screen.origin.x,
            screen.bottom() - self.bottom(),
            self.size.width,
            self.size.height,
        )
    }
}

pub fn is_supported_app(bundle: &str) -> bool {
    matches!(
        bundle,
        "com.apple.finder"
            | "com.apple.Safari"
            | "com.apple.SafariTechnologyPreview"
            | "com.brave.Browser"
            | "com.brave.Browser.beta"
            | "com.brave.Browser.nightly"
    )
}

pub struct Selection {
    pub labels: Vec<String>,
    prefix: String,
    shown: Vec<bool>,
}

impl Selection {
    pub fn new(alphabet: &str, count: usize) -> Self {
        Self {
            labels: hint_labels::labels(alphabet, count),
            prefix: String::new(),
            shown: vec![true; count],
        }
    }

    pub fn backspace(&mut self) {
        self.prefix.pop();
    }

    pub fn accepts(&self, label: &str) -> bool {
        label.starts_with(&self.prefix)
    }

    pub fn keep_visible(&mut self, shown: impl Fn(usize) -> bool) {
        for (index, exists) in self.shown.iter_mut().enumerate() {
            *exists = shown(index);
        }
    }

    pub fn letter(&mut self, letter: char) -> Option<usize> {
        self.prefix.push(letter.to_ascii_uppercase());
        if let Some(index) = self
            .labels
            .iter()
            .zip(&self.shown)
            .position(|(label, &shown)| shown && label == &self.prefix)
        {
            return Some(index);
        }
        if !self
            .labels
            .iter()
            .zip(&self.shown)
            .any(|(label, &shown)| shown && label.starts_with(&self.prefix))
        {
            self.prefix.pop();
        }
        None
    }
}

pub fn badge_positions(
    screen: Rect,
    targets: impl IntoIterator<Item = (Rect, f64)>,
) -> Vec<Option<Rect>> {
    let mut occupied = Vec::new();
    let mut placements = Vec::new();
    for (target, width) in targets {
        let height = 18.0;
        let x = target.right() + 2.0;
        let y = target.origin.y;
        let slot = [
            (x, y),
            (x, y - 20.0),
            (x, y + 20.0),
            (target.origin.x - width - 2.0, y),
            (target.right() - width, y - height - 2.0),
            (target.origin.x, target.bottom() + 2.0),
        ]
        .into_iter()
        .map(|(x, y)| {
            Rect::new(
                x.clamp(
                    screen.origin.x + 2.0,
                    (screen.right() - width - 2.0).max(screen.origin.x + 2.0),
                ),
                y.clamp(
                    screen.origin.y + 2.0,
                    (screen.bottom() - height - 2.0).max(screen.origin.y + 2.0),
                ),
                width,
                height,
            )
        })
        .find(|badge| {
            occupied
                .iter()
                .all(|&other| badge.intersection(other).is_none())
        });
        if let Some(badge) = slot {
            occupied.push(badge);
        }
        placements.push(slot);
    }
    placements
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_codes_stay_prefix_free_and_select_by_typing() {
        let mut hints = Selection::new("ASDFGH", 70);
        for (index, label) in hints.labels.iter().enumerate() {
            assert!(
                !hints
                    .labels
                    .iter()
                    .enumerate()
                    .any(|(other, candidate)| other != index && candidate.starts_with(label))
            );
        }
        let code = hints.labels[45].clone();
        for (index, letter) in code.chars().enumerate() {
            assert_eq!(
                hints.letter(letter),
                (index + 1 == code.len()).then_some(45)
            );
        }
        hints.backspace();
        assert!(hints.accepts(&code));
        assert_eq!(hints.letter('Z'), None);
        assert!(hints.accepts(&code));
    }

    #[test]
    fn omitted_badges_do_not_consume_hint_prefixes() {
        let screen = Rect::new(0.0, 0.0, 200.0, 160.0);
        let target = Rect::new(72.0, 55.0, 24.0, 24.0);
        let placements = badge_positions(screen, std::iter::repeat_n((target, 16.0), 30));
        assert!(placements.iter().any(Option::is_none));
        let mut selection = Selection::new("ASDFGH", placements.len());
        selection.keep_visible(|index| placements[index].is_some());
        let missing = placements.iter().position(Option::is_none).unwrap();
        let code = selection.labels[missing].clone();
        assert!(
            code.chars()
                .all(|letter| selection.letter(letter).is_none())
        );
    }

    #[test]
    fn badges_stay_on_the_target_display_without_covering_roomy_targets() {
        let display = Rect::new(-1440.0, -250.0, 1440.0, 900.0);
        let target = Rect::new(-300.0, 20.0, 65.0, 25.0);
        let edge = Rect::new(-25.0, 630.0, 25.0, 20.0);
        let badges = badge_positions(display, [(target, 16.0), (target, 16.0), (edge, 30.0)]);
        let badges: Vec<_> = badges.into_iter().map(Option::unwrap).collect();
        assert!(badges[0].intersection(target).is_none());
        assert!(badges[0].intersection(badges[1]).is_none());
        for badge in badges {
            assert_eq!(badge.intersection(display), Some(badge));
        }
        assert_eq!(
            target.local_appkit(display),
            Rect::new(1140.0, 605.0, 65.0, 25.0)
        );
    }
}
