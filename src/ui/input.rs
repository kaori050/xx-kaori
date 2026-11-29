//! Single-line editor (unicode-aware) with history and an optional mask for secrets.

#[derive(Debug, Default, Clone)]
pub struct LineEdit {
    pub text: String,
    cursor: usize, // in chars
    pub history: Vec<String>,
    hpos: Option<usize>,
    draft: String,
}

impl LineEdit {
    pub fn new(text: &str) -> Self {
        Self { text: text.into(), cursor: text.chars().count(), ..Default::default() }
    }
    fn byte(&self, ch: usize) -> usize {
        self.text.char_indices().nth(ch).map(|(b, _)| b).unwrap_or(self.text.len())
    }
    pub fn set(&mut self, text: &str) {
        self.text = text.into();
        self.cursor = text.chars().count();
    }
    pub fn clear(&mut self) {
        self.set("");
    }
    pub fn insert(&mut self, c: char) {
        let b = self.byte(self.cursor);
        self.text.insert(b, c);
        self.cursor += 1;
    }
    pub fn insert_str(&mut self, s: &str) {
        for c in s.chars().filter(|c| *c != '\r') {
            self.insert(if c == '\n' { ' ' } else { c });
        }
    }
    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let b = self.byte(self.cursor);
            self.text.remove(b);
        }
    }
    pub fn delete(&mut self) {
        if self.cursor < self.text.chars().count() {
            let b = self.byte(self.cursor);
            self.text.remove(b);
        }
    }
    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }
    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.text.chars().count());
    }
    pub fn home(&mut self) {
        self.cursor = 0;
    }
    pub fn end(&mut self) {
        self.cursor = self.text.chars().count();
    }
    pub fn delete_word(&mut self) {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.cursor;
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        let (a, b) = (self.byte(i), self.byte(self.cursor));
        self.text.replace_range(a..b, "");
        self.cursor = i;
    }
    pub fn take(&mut self) -> String {
        let t = std::mem::take(&mut self.text);
        self.cursor = 0;
        if !t.trim().is_empty() && self.history.last() != Some(&t) {
            self.history.push(t.clone());
            if self.history.len() > 100 {
                self.history.remove(0);
            }
        }
        self.hpos = None;
        t
    }
    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let pos = match self.hpos {
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
            Some(p) => p.saturating_sub(1),
        };
        self.hpos = Some(pos);
        let t = self.history[pos].clone();
        self.set(&t);
    }
    pub fn history_next(&mut self) {
        let Some(p) = self.hpos else { return };
        if p + 1 >= self.history.len() {
            self.hpos = None;
            let d = std::mem::take(&mut self.draft);
            self.set(&d);
        } else {
            self.hpos = Some(p + 1);
            let t = self.history[p + 1].clone();
            self.set(&t);
        }
    }
    /// (visible text, cursor column) for a field `width` cells wide; `mask` hides secrets.
    pub fn view(&self, width: usize, mask: bool) -> (String, usize) {
        let chars: Vec<char> = if mask { vec!['•'; self.text.chars().count()] } else { self.text.chars().collect() };
        let width = width.max(1);
        let start = self.cursor.saturating_sub(width - 1);
        let visible: String = chars.iter().skip(start).take(width).collect();
        (visible, self.cursor - start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_and_history() {
        let mut e = LineEdit::default();
        for c in "héllo wörld".chars() {
            e.insert(c);
        }
        e.delete_word();
        assert_eq!(e.text, "héllo ");
        e.left();
        e.backspace();
        assert_eq!(e.text, "héll ");
        e.home();
        e.delete();
        assert_eq!(e.text, "éll ");
        assert_eq!(e.take(), "éll ");
        e.set("second");
        e.take();
        e.set("draft");
        e.history_prev();
        assert_eq!(e.text, "second");
        e.history_prev();
        assert_eq!(e.text, "éll ");
        e.history_next();
        e.history_next();
        assert_eq!(e.text, "draft");
        let (v, c) = LineEdit::new("secret").view(10, true);
        assert_eq!((v.as_str(), c), ("••••••", 6));
    }
}
