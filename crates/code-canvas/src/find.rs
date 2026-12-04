//! What the find bar looks for: a text in the lines of a file, or files and folders by name.

use std::cmp::Reverse;

use canvas_core::Site;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Options {
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

pub struct Matcher {
    how: How,
    word: bool,
}

enum How {
    Text { wanted: Vec<char>, fold: bool },
    Regex(regex::Regex),
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn folded(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn alone(before: Option<char>, after: Option<char>) -> bool {
    !before.is_some_and(is_word) && !after.is_some_and(is_word)
}

impl Matcher {
    /// Without Match Case a query in lowercase ignores case and one with a capital is exact
    /// (a regular expression just ignores case).
    pub fn new(query: &str, options: Options) -> Result<Matcher, String> {
        let how = if options.regex {
            let built = regex::RegexBuilder::new(query).case_insensitive(!options.case).build();
            How::Regex(built.map_err(|e| canvas_core::grep::short_error(&e.to_string()))?)
        } else {
            let fold = !options.case && !query.chars().any(char::is_uppercase);
            let wanted = query.chars().map(|c| if fold { folded(c) } else { c }).collect();
            How::Text { wanted, fold }
        };
        Ok(Matcher { how, word: options.word })
    }

    /// Every match in `line`, as (column, length) in characters, until `found` says stop.
    pub fn each(&self, line: &str, mut found: impl FnMut(usize, usize) -> bool) {
        match &self.how {
            How::Text { wanted, fold } => {
                let n = wanted.len();
                if n == 0 {
                    return;
                }
                let text: Vec<char> = line.chars().map(|c| if *fold { folded(c) } else { c }).collect();
                let mut from = 0;
                while from + n <= text.len() {
                    let fits = text[from..from + n] == wanted[..];
                    let whole = !self.word || alone(from.checked_sub(1).map(|i| text[i]), text.get(from + n).copied());
                    if !(fits && whole) {
                        from += 1;
                        continue;
                    }
                    if !found(from, n) {
                        return;
                    }
                    from += n;
                }
            }
            How::Regex(re) => {
                let (mut col, mut counted) = (0, 0);
                for m in re.find_iter(line) {
                    if self.word && !alone(line[..m.start()].chars().next_back(), line[m.end()..].chars().next()) {
                        continue;
                    }
                    col += line[counted..m.start()].chars().count();
                    counted = m.start();
                    if !found(col, m.as_str().chars().count()) {
                        return;
                    }
                }
            }
        }
    }

    /// Like `each`, for the text of a file as it is typed (with its tabs): columns and lengths are
    /// those of the display, where a tab fills up to the next tab stop.
    pub fn each_display(&self, line: &str, mut found: impl FnMut(usize, usize) -> bool) {
        if !line.contains('\t') {
            return self.each(line, found);
        }
        let mut shown = Vec::with_capacity(line.len() + 1);
        let mut at = 0;
        for c in line.chars() {
            shown.push(at);
            at += if c == '\t' { canvas_core::TAB_WIDTH - at % canvas_core::TAB_WIDTH } else { 1 };
        }
        shown.push(at);
        self.each(line, |col, len| found(shown[col], shown[col + len] - shown[col]));
    }

    pub fn first(&self, text: &str) -> Option<(usize, usize)> {
        let mut hit = None;
        self.each(text, |col, len| {
            hit = Some((col, len));
            false
        });
        hit
    }

    /// What replaces the match at `col` (in characters) of `line`: with a regular expression `$1`
    /// and `${name}` take its groups; Preserve Case gives it the case of the text it replaces.
    pub fn replacement(&self, line: &str, col: usize, len: usize, with: &str, preserve: bool) -> String {
        let start = line.char_indices().nth(col).map_or(line.len(), |(at, _)| at);
        let mut out = String::new();
        match &self.how {
            How::Regex(re) => {
                match re.captures_at(line, start).filter(|caps| caps.get(0).is_some_and(|m| m.start() == start)) {
                    Some(caps) => caps.expand(&canvas_core::grep::expansion(with), &mut out),
                    None => out.push_str(with),
                }
            }
            How::Text { .. } => out.push_str(with),
        }
        if !preserve {
            return out;
        }
        let found: String = line[start..].chars().take(len).collect();
        preserve_case(&found, &out)
    }
}

/// The most matches kept for one file.
pub const MOST_HITS: usize = 100_000;

#[derive(PartialEq, Eq)]
struct Key {
    file: u32,
    query: String,
    options: Options,
}

/// The matches of a query in one file, kept between keystrokes and Next/Previous: only the lines
/// that changed since the last look are searched again.
#[derive(Default)]
pub struct Cache {
    key: Option<Key>,
    rev: u64,
    hashes: Vec<u64>,
    hits: Vec<Site>,
}

fn hashed(line: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}

impl Cache {
    pub fn hits(&self) -> &[Site] {
        &self.hits
    }

    pub fn forget(&mut self) {
        *self = Cache::default();
    }

    /// Whether the cache holds the matches of this very text (`rev` names the text typed so far).
    pub fn holds(&self, file: u32, query: &str, options: Options, rev: u64) -> bool {
        self.rev == rev && self.key.as_ref().is_some_and(|k| k.file == file && k.query == query && k.options == options)
    }

    /// Brings the matches up to date with the `count` lines given by `line`.
    #[allow(clippy::too_many_arguments)]
    pub fn refresh<'a>(
        &mut self,
        file: u32,
        query: &str,
        options: Options,
        rev: u64,
        matcher: &Matcher,
        count: usize,
        line: impl Fn(usize) -> &'a str,
    ) {
        let same = self.key.as_ref().is_some_and(|k| k.file == file && k.query == query && k.options == options);
        let hashes: Vec<u64> = (0..count).map(|i| hashed(line(i))).collect();
        let scan = |from: usize, to: usize| {
            let mut found = Vec::new();
            for at in from..to {
                if found.len() >= MOST_HITS {
                    break;
                }
                matcher.each_display(line(at), |col, len| {
                    found.push(Site { file, line: at as u32, col: col as u32, len: len as u32 });
                    found.len() < MOST_HITS
                });
            }
            found
        };
        self.rev = rev;
        if !same {
            self.hits = scan(0, count);
            self.hashes = hashes;
            self.key = Some(Key { file, query: query.to_string(), options });
            return;
        }
        if hashes == self.hashes {
            return;
        }
        let (old, new) = (self.hashes.len(), hashes.len());
        let shared = old.min(new);
        let before = (0..shared).take_while(|&i| hashes[i] == self.hashes[i]).count();
        let after = (0..shared - before).take_while(|&i| hashes[new - 1 - i] == self.hashes[old - 1 - i]).count();
        let (old_end, new_end) = (old - after, new - after);
        let start = self.hits.partition_point(|h| (h.line as usize) < before);
        let end = self.hits.partition_point(|h| (h.line as usize) < old_end);
        let fresh = scan(before, new_end);
        for hit in &mut self.hits[end..] {
            hit.line = (hit.line as usize + new_end - old_end) as u32;
        }
        self.hits.splice(start..end, fresh);
        self.hits.truncate(MOST_HITS);
        self.hashes = hashes;
    }
}

pub fn preserve_case(found: &str, with: &str) -> String {
    let letters = || found.chars().filter(|c| c.is_alphabetic());
    if letters().next().is_none() {
        return with.to_string();
    }
    if letters().all(char::is_uppercase) {
        return with.to_uppercase();
    }
    if letters().all(char::is_lowercase) {
        return with.to_lowercase();
    }
    let mut chars = with.chars();
    match (found.chars().next().is_some_and(char::is_uppercase), chars.next()) {
        (true, Some(first)) => first.to_uppercase().chain(chars).collect(),
        _ => with.to_string(),
    }
}

/// The paths whose name or path holds `query`, best first: the whole name, then the start of the
/// name, then anywhere in the name, then anywhere in the path. Only when none holds it (and it is
/// plain text) the ones that hold its letters in order, the tightest first.
pub fn names(paths: &[&str], query: &str, options: Options) -> Result<Vec<usize>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let matcher = Matcher::new(query, options)?;
    let tier = |path: &str| {
        let name = path.rsplit('/').next().unwrap_or(path);
        match matcher.first(name) {
            Some((0, len)) if len == name.chars().count() => Some(4),
            Some((0, _)) => Some(3),
            Some(_) => Some(2),
            None => matcher.first(path).map(|_| 1),
        }
    };
    let mut ranked: Vec<(u8, usize, usize)> =
        paths.iter().enumerate().filter_map(|(i, path)| Some((tier(path)?, 0, i))).collect();
    if ranked.is_empty() && !options.regex && !options.word {
        let exact = options.case || query.chars().any(char::is_uppercase);
        ranked = paths.iter().enumerate().filter_map(|(i, path)| Some((0, spread(path, query, exact)?, i))).collect();
    }
    ranked.sort_by_key(|&(tier, span, i)| (Reverse(tier), span, paths[i].len(), paths[i]));
    Ok(ranked.into_iter().map(|(.., i)| i).collect())
}

/// How far apart the letters of `query` lie in `path`, taken in order; `None` when they are not all there.
fn spread(path: &str, query: &str, exact: bool) -> Option<usize> {
    let same = |c: char| if exact { c } else { folded(c) };
    let mut wanted = query.chars().filter(|c| !c.is_whitespace()).map(same).peekable();
    let (mut first, mut last) = (None, 0);
    for (at, c) in path.chars().map(same).enumerate() {
        if wanted.peek() == Some(&c) {
            wanted.next();
            first.get_or_insert(at);
            last = at;
        }
    }
    wanted.peek().is_none().then(|| last - first.unwrap_or(last))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(query: &str, options: Options, line: &str) -> Vec<(usize, usize)> {
        let matcher = Matcher::new(query, options).unwrap();
        let mut out = Vec::new();
        matcher.each(line, |col, len| {
            out.push((col, len));
            true
        });
        out
    }

    const PLAIN: Options = Options { case: false, word: false, regex: false };

    #[test]
    fn lowercase_ignores_case_and_a_capital_is_exact() {
        assert_eq!(hits("alpha", PLAIN, "Alpha alpha"), vec![(0, 5), (6, 5)]);
        assert_eq!(hits("Alpha", PLAIN, "Alpha alpha"), vec![(0, 5)]);
        assert_eq!(hits("alpha", Options { case: true, ..PLAIN }, "Alpha alpha"), vec![(6, 5)]);
    }

    #[test]
    fn plain_text_takes_every_character_literally() {
        assert_eq!(hits("a.b", PLAIN, "axb a.b"), vec![(4, 3)]);
        assert_eq!(hits("$1", PLAIN, "x $1"), vec![(2, 2)]);
        assert_eq!(hits("aa", PLAIN, "aaaa"), vec![(0, 2), (2, 2)]);
        assert!(hits("", PLAIN, "abc").is_empty());
    }

    #[test]
    fn whole_word_skips_matches_inside_words() {
        let word = Options { word: true, ..PLAIN };
        assert_eq!(hits("foo", word, "foofoo food foo foo_bar (foo)"), vec![(12, 3), (25, 3)]);
        let both = Options { word: true, regex: true, ..PLAIN };
        assert_eq!(hits("f.o", both, "food foo"), vec![(5, 3)]);
    }

    #[test]
    fn regex_columns_count_characters() {
        let re = Options { regex: true, ..PLAIN };
        assert_eq!(hits("a.b", re, "ñé axb"), vec![(3, 3)]);
        assert_eq!(hits("^start", re, "start start"), vec![(0, 5)]);
        assert_eq!(hits("x*", re, "ab"), vec![(0, 0), (1, 0), (2, 0)]);
        assert_eq!(hits("ALPHA", re, "alpha"), vec![(0, 5)]);
        assert_eq!(hits("ALPHA", Options { case: true, ..re }, "alpha"), vec![]);
        assert!(Matcher::new("(unclosed", re).is_err());
    }

    #[test]
    fn zero_width_matches_are_kept_and_the_search_moves_on() {
        let re = Options { regex: true, ..PLAIN };
        assert_eq!(hits("^", re, "ab"), vec![(0, 0)]);
        assert_eq!(hits("$", re, "ab"), vec![(2, 0)]);
        assert_eq!(hits(r"\b", re, "ab cd"), vec![(0, 0), (2, 0), (3, 0), (5, 0)]);
        assert_eq!(hits("x*", re, "ñé"), vec![(0, 0), (1, 0), (2, 0)]);
        assert_eq!(hits("a|", re, "ba"), vec![(0, 0), (1, 1)]);
    }

    #[test]
    fn matches_past_the_old_column_limit_are_found() {
        let line = format!("{}needle", "x".repeat(70_000));
        assert_eq!(hits("needle", PLAIN, &line), vec![(70_000, 6)]);
        let re = Options { regex: true, ..PLAIN };
        assert_eq!(hits("needle", re, &line), vec![(70_000, 6)]);
    }

    fn shown(query: &str, options: Options, line: &str) -> Vec<(usize, usize)> {
        let matcher = Matcher::new(query, options).unwrap();
        let mut out = Vec::new();
        matcher.each_display(line, |col, len| {
            out.push((col, len));
            true
        });
        out
    }

    #[test]
    fn the_source_text_is_searched_and_the_columns_are_those_of_the_display() {
        assert_eq!(shown("b", PLAIN, "\tab\tb"), vec![(5, 1), (8, 1)]);
        assert_eq!(shown("\t", PLAIN, "a\tb"), vec![(1, 3)]);
        assert_eq!(shown(r"\t", Options { regex: true, ..PLAIN }, "\t\t"), vec![(0, 4), (4, 4)]);
        assert_eq!(shown("a b", PLAIN, "a\tb a b"), vec![(6, 3)]);
        assert_eq!(shown("b", PLAIN, "no tabs b"), hits("b", PLAIN, "no tabs b"));
    }

    fn look(cache: &mut Cache, query: &str, rev: u64, text: &str) -> Vec<(u32, u32, u32)> {
        let matcher = Matcher::new(query, PLAIN).unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        cache.refresh(0, query, PLAIN, rev, &matcher, lines.len(), |i| lines[i]);
        cache.hits().iter().map(|h| (h.line, h.col, h.len)).collect()
    }

    #[test]
    fn the_cache_updates_only_what_an_edit_touched() {
        let mut cache = Cache::default();
        assert_eq!(look(&mut cache, "ab", 1, "ab\nxx\nab ab\nyy"), vec![(0, 0, 2), (2, 0, 2), (2, 3, 2)]);
        assert!(cache.holds(0, "ab", PLAIN, 1) && !cache.holds(0, "ab", PLAIN, 2) && !cache.holds(1, "ab", PLAIN, 1));
        assert_eq!(look(&mut cache, "ab", 2, "ab\nxab\nab ab\nyy"), vec![(0, 0, 2), (1, 1, 2), (2, 0, 2), (2, 3, 2)]);
        let longer = look(&mut cache, "ab", 3, "ab\nnew\nxx\nxab\nab ab\nyy");
        assert_eq!(longer, vec![(0, 0, 2), (3, 1, 2), (4, 0, 2), (4, 3, 2)]);
        assert_eq!(look(&mut cache, "ab", 4, "ab\nyy"), vec![(0, 0, 2)]);
        assert_eq!(look(&mut cache, "ab", 5, "ab\nyy"), vec![(0, 0, 2)]);
        assert_eq!(look(&mut cache, "ab", 6, ""), vec![]);
        assert_eq!(look(&mut cache, "yy", 7, "ab\nyy"), vec![(1, 0, 2)]);
    }

    #[test]
    fn the_cache_agrees_with_a_fresh_search_after_any_edit() {
        let texts = ["a\na\na", "a\nb\na", "b\na\na\na", "a", "", "a\na\nb\nb\na\na", "b\nb"];
        let mut cache = Cache::default();
        for (rev, text) in texts.iter().enumerate() {
            let cached = look(&mut cache, "a", rev as u64, text);
            let fresh = look(&mut Cache::default(), "a", 0, text);
            assert_eq!(cached, fresh, "{text:?}");
        }
    }

    #[test]
    fn regex_replacements_take_groups() {
        let matcher = Matcher::new(r"(\w+)@(\w+)", Options { regex: true, ..PLAIN }).unwrap();
        assert_eq!(matcher.replacement("ñ me@home", 2, 7, "$2 of $1", false), "home of me");
        assert_eq!(matcher.replacement("me@home", 0, 7, "$1x\\t$2", false), "mex\thome", "as the Search panel does");
        let plain = Matcher::new("x", PLAIN).unwrap();
        assert_eq!(plain.replacement("x", 0, 1, "$1", false), "$1");
    }

    #[test]
    fn preserve_case_follows_the_text_replaced() {
        assert_eq!(preserve_case("FOO", "bar"), "BAR");
        assert_eq!(preserve_case("foo", "Bar"), "bar");
        assert_eq!(preserve_case("Foo", "bar"), "Bar");
        assert_eq!(preserve_case("fOO", "bar"), "bar");
        assert_eq!(preserve_case("123", "Bar"), "Bar");
        let matcher = Matcher::new("foo", PLAIN).unwrap();
        assert_eq!(matcher.replacement("a Foo", 2, 3, "bar", true), "Bar");
    }

    #[test]
    fn names_rank_the_name_before_the_path() {
        let paths = ["src/app.rs", "src/app", "src/application.rs", "app/main.rs", "src/my_app.rs", "docs/x.md"];
        let found = names(&paths, "app", PLAIN).unwrap();
        let order: Vec<&str> = found.iter().map(|&i| paths[i]).collect();
        assert_eq!(order, ["src/app", "src/app.rs", "src/application.rs", "src/my_app.rs", "app/main.rs"]);
        assert!(names(&paths, "  ", PLAIN).unwrap().is_empty());
    }

    #[test]
    fn names_fall_back_to_letters_in_order_only_when_nothing_holds_the_text() {
        let paths = ["src/main.rs", "lib/m/data/l.rs", "src/model.rs"];
        let found = names(&paths, "mdl", PLAIN).unwrap();
        assert_eq!(found.iter().map(|&i| paths[i]).collect::<Vec<_>>(), ["src/model.rs", "lib/m/data/l.rs"]);
        assert_eq!(names(&paths, "main", PLAIN).unwrap(), vec![0]);
        assert!(names(&paths, "mdl", Options { word: true, ..PLAIN }).unwrap().is_empty());
    }

    #[test]
    fn names_take_case_word_and_regex() {
        let paths = ["src/App.rs", "src/app.rs", "src/apps.rs"];
        assert_eq!(names(&paths, "App", PLAIN).unwrap(), vec![0]);
        assert_eq!(names(&paths, "app", Options { case: true, ..PLAIN }).unwrap(), vec![1, 2]);
        assert_eq!(names(&paths, "app", Options { word: true, ..PLAIN }).unwrap(), vec![0, 1]);
        assert_eq!(names(&paths, r"^apps?\.rs$", Options { regex: true, ..PLAIN }).unwrap(), vec![0, 1, 2]);
        assert!(names(&paths, "[", Options { regex: true, ..PLAIN }).is_err());
    }
}
