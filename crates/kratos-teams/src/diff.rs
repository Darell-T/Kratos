use serde::{Deserialize, Serialize};

pub const GIT_DIFF_ARGS: [&str; 9] = [
    "-c",
    "core.quotePath=false",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "-U0",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRange {
    pub first: u32,
    pub last: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    pub ranges: Vec<LineRange>,
    pub added: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    pub files: Vec<DiffFile>,
}

impl Diff {
    pub fn parse(text: &str) -> Diff {
        let mut walker = Walker::default();
        for line in text.lines() {
            walker.feed(line);
        }
        walker.finish()
    }

    pub fn touches(&self, path: &str, line: u32) -> bool {
        self.files
            .iter()
            .filter(|file| file.path == path)
            .flat_map(|file| &file.ranges)
            .any(|range| (range.first..=range.last).contains(&line))
    }
}

#[derive(Default)]
enum WalkState {
    #[default]
    Outside,
    File(DiffFile),
    Hunk {
        file: DiffFile,
        hunk: Hunk,
    },
}

#[derive(Default)]
struct Walker {
    files: Vec<DiffFile>,
    state: WalkState,
}

enum Block {
    None,
    Deleted,
    Added { first: u32 },
}

struct Hunk {
    old_left: u32,
    new_left: u32,
    next_new: u32,
    block: Block,
}

impl Walker {
    fn feed(&mut self, line: &str) {
        self.state = match std::mem::take(&mut self.state) {
            WalkState::Hunk { file, hunk } => feed_hunk_line(file, hunk, line),
            WalkState::Outside => self.feed_outside(None, line),
            WalkState::File(file) => self.feed_outside(Some(file), line),
        };
    }

    fn feed_outside(&mut self, open: Option<DiffFile>, line: &str) -> WalkState {
        if line.starts_with("diff ") {
            self.files.extend(open);
            return WalkState::Outside;
        }
        if let Some(header) = line.strip_prefix("+++ ") {
            self.files.extend(open);
            return match diff_path(header) {
                Some(path) => WalkState::File(DiffFile {
                    path,
                    ranges: Vec::new(),
                    added: Vec::new(),
                }),
                None => WalkState::Outside,
            };
        }
        match open {
            Some(file) => match Hunk::open(line) {
                Some(hunk) => WalkState::Hunk { file, hunk },
                None => WalkState::File(file),
            },
            None => WalkState::Outside,
        }
    }

    fn finish(mut self) -> Diff {
        match self.state {
            WalkState::Outside => {}
            WalkState::File(file) => self.files.push(file),
            WalkState::Hunk { mut file, mut hunk } => {
                hunk.close_block(&mut file.ranges);
                self.files.push(file);
            }
        }
        Diff { files: self.files }
    }
}

fn feed_hunk_line(mut file: DiffFile, mut hunk: Hunk, line: &str) -> WalkState {
    match line.as_bytes().first() {
        Some(b'+') => {
            hunk.add();
            file.added.push(line[1..].to_owned());
        }
        Some(b'-') => hunk.remove(),
        Some(b' ') | None => hunk.context(&mut file.ranges),
        Some(_) => return WalkState::Hunk { file, hunk },
    }
    if hunk.is_finished() {
        hunk.close_block(&mut file.ranges);
        return WalkState::File(file);
    }
    WalkState::Hunk { file, hunk }
}

impl Hunk {
    fn open(line: &str) -> Option<Hunk> {
        let spec = line.strip_prefix("@@ -")?;
        let (old, rest) = spec.split_once(" +")?;
        let (new, _) = rest.split_once(" @@")?;
        let (_, old_count) = hunk_span(old)?;
        let (new_first, new_count) = hunk_span(new)?;
        let next_new = if new_count == 0 {
            new_first.saturating_add(1)
        } else {
            new_first
        };
        Some(Hunk {
            old_left: old_count,
            new_left: new_count,
            next_new,
            block: Block::None,
        })
    }

    fn is_finished(&self) -> bool {
        self.old_left == 0 && self.new_left == 0
    }

    fn add(&mut self) {
        if !matches!(self.block, Block::Added { .. }) {
            self.block = Block::Added {
                first: self.next_new,
            };
        }
        self.next_new = self.next_new.saturating_add(1);
        self.new_left = self.new_left.saturating_sub(1);
    }

    fn remove(&mut self) {
        if matches!(self.block, Block::None) {
            self.block = Block::Deleted;
        }
        self.old_left = self.old_left.saturating_sub(1);
    }

    fn context(&mut self, ranges: &mut Vec<LineRange>) {
        self.close_block(ranges);
        self.next_new = self.next_new.saturating_add(1);
        self.old_left = self.old_left.saturating_sub(1);
        self.new_left = self.new_left.saturating_sub(1);
    }

    fn close_block(&mut self, ranges: &mut Vec<LineRange>) {
        let range = match std::mem::replace(&mut self.block, Block::None) {
            Block::None => return,
            Block::Added { first } => LineRange {
                first,
                last: self.next_new.saturating_sub(1),
            },
            Block::Deleted => LineRange {
                first: self.next_new.saturating_sub(1).max(1),
                last: self.next_new,
            },
        };
        ranges.push(range);
    }
}

fn hunk_span(spec: &str) -> Option<(u32, u32)> {
    match spec.split_once(',') {
        Some((first, count)) => Some((first.parse().ok()?, count.parse().ok()?)),
        None => Some((spec.parse().ok()?, 1)),
    }
}

fn diff_path(header: &str) -> Option<String> {
    let raw = header.strip_suffix('\t').unwrap_or(header);
    if raw == "/dev/null" {
        return None;
    }
    let path = match raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        Some(quoted) => unquote(quoted),
        None => raw.to_owned(),
    };
    let without_prefix = path.strip_prefix("b/").map(str::to_owned);
    Some(without_prefix.unwrap_or(path))
}

fn unquote(quoted: &str) -> String {
    let mut bytes: Vec<u8> = Vec::with_capacity(quoted.len());
    let mut rest = quoted.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        let Some((&escape, tail)) = rest.split_first() else {
            bytes.push(b'\\');
            break;
        };
        rest = tail;
        match escape {
            b'0'..=b'3' if rest.len() >= 2 => {
                let digits = [escape, rest[0], rest[1]];
                match std::str::from_utf8(&digits)
                    .ok()
                    .and_then(|text| u8::from_str_radix(text, 8).ok())
                {
                    Some(value) => {
                        bytes.push(value);
                        rest = &rest[2..];
                    }
                    None => bytes.extend([b'\\', escape]),
                }
            }
            b'a' => bytes.push(0x07),
            b'b' => bytes.push(0x08),
            b't' => bytes.push(b'\t'),
            b'n' => bytes.push(b'\n'),
            b'v' => bytes.push(0x0b),
            b'f' => bytes.push(0x0c),
            b'r' => bytes.push(b'\r'),
            other => bytes.push(other),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
