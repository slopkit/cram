//! `version_files`: the other files that carry an app's version, rewritten by
//! `cram bump` and verified by `cram version check`.
//!
//! Each entry of an app's `version_files` is a path or glob relative to the
//! directory holding `cram.toml`. How a file is rewritten depends on its name:
//!
//! - `Cargo.lock`: only `[[package]]` entries that have no `source`
//!   (workspace and path packages), plus the unqualified `"name <version>"`
//!   references to them in `dependencies`. Registry packages that happen to
//!   share the version are never touched. When a `Cargo.toml` sits beside the
//!   lock, only its workspace members count, so a vendored crate patched in
//!   by path keeps its own version even when it equals the app's.
//! - `package-lock.json` / `npm-shrinkwrap.json`: the top-level `"version"`,
//!   and the `version` of `packages[""]` and of every `packages` entry outside
//!   `node_modules/`, with every other byte preserved.
//! - anything else: `<version>` as a whole quoted string (`"0.1.0"` or
//!   `'0.1.0'`) on lines that contain `version` in any case.
//!
//! Every file is *located* first: [`locate`] returns the byte ranges that hold
//! the version. A file with no such range is drift (for `check`) or a reason to
//! refuse the whole bump, so nothing is written unless every file can be
//! rewritten.

use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

/// Directories a `**` never descends into.
const SKIPPED_DIRS: &[&str] = &["node_modules", "target"];

// ---------------------------------------------------------------- locating

/// Byte ranges in `text` that hold `version` for the file kind implied by
/// `name`. Empty when the file does not carry that version.
pub fn locate(name: &str, text: &str, version: &str) -> Result<Vec<Range<usize>>> {
    match name {
        "Cargo.lock" => Ok(locate_cargo_lock(text, version, None)),
        "package-lock.json" | "npm-shrinkwrap.json" => locate_package_lock(text, version),
        _ => Ok(locate_generic(text, version)),
    }
}

/// [`locate`] for the file at `path`: a `Cargo.lock` is narrowed to the
/// members of the workspace whose `Cargo.toml` sits beside it.
fn locate_file(path: &Path, text: &str, version: &str) -> Result<Vec<Range<usize>>> {
    let name = file_name(path);
    if name == "Cargo.lock" {
        let members = path.parent().and_then(workspace_members);
        return Ok(locate_cargo_lock(text, version, members.as_ref()));
    }
    locate(&name, text, version)
}

/// The package names of the Cargo workspace rooted at `root`: its own
/// package, its `workspace.members` (minus `exclude`), and every path
/// dependency of those that lies inside `root`, as Cargo counts them. `None`
/// when `root` has no readable `Cargo.toml` or no package was found.
fn workspace_members(root: &Path) -> Option<HashSet<String>> {
    let root = normalize(root);
    let root = root.as_path();
    let read = |dir: &Path| -> Option<toml::Value> {
        let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
        toml::from_str(&text).ok()
    };
    let top = read(root)?;
    let workspace = top.get("workspace");
    let shared_deps = workspace.and_then(|w| w.get("dependencies"));
    let excluded: Vec<PathBuf> = workspace
        .and_then(|w| w.get("exclude"))
        .and_then(|e| e.as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| e.as_str())
        .map(|e| normalize(&root.join(e)))
        .collect();

    let mut queue = vec![root.to_path_buf()];
    for pattern in workspace
        .and_then(|w| w.get("members"))
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str())
    {
        let mut parts: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
        parts.push("Cargo.toml");
        let mut found = Vec::new();
        if walk(root, &parts, &mut found).is_ok() {
            queue.extend(
                found
                    .iter()
                    .filter_map(|m| m.parent())
                    .map(Path::to_path_buf),
            );
        }
    }

    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    while let Some(dir) = queue.pop() {
        let dir = normalize(&dir);
        if !dir.starts_with(root) || excluded.iter().any(|e| dir.starts_with(e)) {
            continue;
        }
        if !seen.insert(dir.clone()) {
            continue;
        }
        let Some(manifest) = read(&dir) else { continue };
        if let Some(name) = manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
        {
            names.insert(name.to_string());
        }
        let mut tables = vec![&manifest];
        if let Some(targets) = manifest.get("target").and_then(|t| t.as_table()) {
            tables.extend(targets.values());
        }
        for table in tables {
            for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
                let Some(deps) = table.get(kind).and_then(|d| d.as_table()) else {
                    continue;
                };
                for (key, dep) in deps {
                    let inherited = dep.get("workspace").and_then(|w| w.as_bool()) == Some(true);
                    let (base, dep) = if inherited {
                        (root, shared_deps.and_then(|d| d.get(key)))
                    } else {
                        (dir.as_path(), Some(dep))
                    };
                    if let Some(path) = dep.and_then(|d| d.get("path")).and_then(|p| p.as_str()) {
                        queue.push(base.join(path));
                    }
                }
            }
        }
    }
    (!names.is_empty()).then_some(names)
}

/// `path` with `.` and `..` resolved lexically.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `text` with every range replaced by `new`.
pub fn splice(text: &str, ranges: &[Range<usize>], new: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for r in ranges {
        out.push_str(&text[at..r.start]);
        out.push_str(new);
        at = r.end;
    }
    out.push_str(&text[at..]);
    out
}

fn lines_with_offsets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    text.split_inclusive('\n').map(move |line| {
        let start = offset;
        offset += line.len();
        (start, line)
    })
}

fn locate_generic(text: &str, version: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for (start, line) in lines_with_offsets(text) {
        if !line.to_ascii_lowercase().contains("version") {
            continue;
        }
        for quote in ['"', '\''] {
            let needle = format!("{quote}{version}{quote}");
            for (at, _) in line.match_indices(&needle) {
                let from = start + at + 1;
                found.push(from..from + version.len());
            }
        }
    }
    found.sort_by_key(|r| r.start);
    found
}

/// The string between the quotes of `<key> = "<value>"`, as a range into
/// `line`, when `line` is exactly that assignment.
fn toml_string_assignment<'a>(line: &'a str, key: &str) -> Option<(&'a str, Range<usize>)> {
    let rest = line.trim_start();
    let rest = rest.strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    let from = line.len() - rest.len();
    Some((&rest[..end], from..from + end))
}

/// `members`, when known, limits the rewrite to those package names.
fn locate_cargo_lock(
    text: &str,
    version: &str,
    members: Option<&HashSet<String>>,
) -> Vec<Range<usize>> {
    struct Package {
        name: String,
        version: Option<(String, Range<usize>)>,
        has_source: bool,
    }
    let mut packages: Vec<Package> = Vec::new();
    let mut in_package = false;
    for (start, line) in lines_with_offsets(text) {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[[package]]";
            if in_package {
                packages.push(Package {
                    name: String::new(),
                    version: None,
                    has_source: false,
                });
            }
            continue;
        }
        if !in_package {
            continue;
        }
        let Some(pkg) = packages.last_mut() else {
            continue;
        };
        if let Some((value, _)) = toml_string_assignment(line, "name") {
            pkg.name = value.to_string();
        } else if let Some((value, range)) = toml_string_assignment(line, "version") {
            pkg.version = Some((value.to_string(), start + range.start..start + range.end));
        } else if toml_string_assignment(line, "source").is_some() {
            pkg.has_source = true;
        }
    }

    let mut found = Vec::new();
    let mut local = HashSet::new();
    for pkg in &packages {
        if pkg.has_source || members.is_some_and(|m| !m.contains(&pkg.name)) {
            continue;
        }
        if let Some((value, range)) = &pkg.version {
            if value == version {
                found.push(range.clone());
                local.insert(pkg.name.as_str());
            }
        }
    }

    // `dependencies` entries that name a local package by version. Cargo only
    // writes `"name version"` when two versions of the name coexist, and a
    // trailing `(source)` marks a registry package, so this is exact.
    if !local.is_empty() {
        for (start, line) in lines_with_offsets(text) {
            let t = line.trim();
            let Some(inner) = t
                .strip_prefix('"')
                .and_then(|r| r.trim_end_matches(',').strip_suffix('"'))
            else {
                continue;
            };
            let Some((name, v)) = inner.split_once(' ') else {
                continue;
            };
            if v == version && local.contains(name) {
                let Some(offset) = line.find(inner) else {
                    continue;
                };
                let at = start + offset;
                found.push(at + name.len() + 1..at + inner.len());
            }
        }
    }
    found.sort_by_key(|r| r.start);
    found
}

/// A just-enough JSON scanner: every string-valued member of every object,
/// with its key path and the byte range of the string's content.
struct JsonScan<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    strings: Vec<(Vec<String>, Range<usize>)>,
}

impl<'a> JsonScan<'a> {
    fn ws(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|b| b.is_ascii_whitespace())
        {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        self.ws();
        if self.bytes.get(self.pos) == Some(&byte) {
            self.pos += 1;
            Ok(())
        } else {
            bail!("expected `{}` at byte {}", byte as char, self.pos)
        }
    }

    /// Parse a string at `pos`; the range excludes the quotes.
    fn string(&mut self) -> Result<Range<usize>> {
        self.expect(b'"')?;
        let from = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            match b {
                b'\\' => self.pos += 2,
                b'"' => {
                    let range = from..self.pos;
                    self.pos += 1;
                    return Ok(range);
                }
                _ => self.pos += 1,
            }
        }
        bail!("unterminated string at byte {from}")
    }

    fn value(&mut self, path: &mut Vec<String>) -> Result<()> {
        self.ws();
        match self.bytes.get(self.pos) {
            Some(b'{') => {
                self.pos += 1;
                self.ws();
                if self.bytes.get(self.pos) == Some(&b'}') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    let key = self.string()?;
                    path.push(self.text[key].to_string());
                    self.expect(b':')?;
                    self.ws();
                    if self.bytes.get(self.pos) == Some(&b'"') {
                        let range = self.string()?;
                        self.strings.push((path.clone(), range));
                    } else {
                        self.value(path)?;
                    }
                    path.pop();
                    self.ws();
                    match self.bytes.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => bail!("expected `,` or `}}` at byte {}", self.pos),
                    }
                }
            }
            Some(b'[') => {
                self.pos += 1;
                self.ws();
                if self.bytes.get(self.pos) == Some(&b']') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    path.push(String::new());
                    self.value(path)?;
                    path.pop();
                    self.ws();
                    match self.bytes.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => bail!("expected `,` or `]` at byte {}", self.pos),
                    }
                }
            }
            Some(b'"') => {
                self.string()?;
                Ok(())
            }
            Some(_) => {
                let from = self.pos;
                while self
                    .bytes
                    .get(self.pos)
                    .is_some_and(|b| !matches!(b, b',' | b'}' | b']') && !b.is_ascii_whitespace())
                {
                    self.pos += 1;
                }
                let token = &self.text[from..self.pos];
                if !matches!(token, "true" | "false" | "null") && token.parse::<f64>().is_err() {
                    bail!("unexpected `{token}` at byte {from}");
                }
                Ok(())
            }
            None => bail!("unexpected end of input"),
        }
    }
}

fn locate_package_lock(text: &str, version: &str) -> Result<Vec<Range<usize>>> {
    let mut scan = JsonScan {
        text,
        bytes: text.as_bytes(),
        pos: 0,
        strings: Vec::new(),
    };
    scan.ws();
    if scan.bytes.get(scan.pos) != Some(&b'{') {
        bail!("not a JSON object");
    }
    scan.value(&mut Vec::new())
        .map_err(|e| anyhow!("not valid JSON: {e}"))?;
    scan.ws();
    if scan.pos != text.len() {
        bail!("not valid JSON: trailing data at byte {}", scan.pos);
    }
    let mut found: Vec<Range<usize>> = scan
        .strings
        .into_iter()
        .filter(|(path, range)| {
            &text[range.clone()] == version
                && match path.as_slice() {
                    [v] => v == "version",
                    [p, key, v] => {
                        p == "packages"
                            && v == "version"
                            && !key.starts_with("node_modules/")
                            && !key.contains("/node_modules/")
                    }
                    _ => false,
                }
        })
        .map(|(_, range)| range)
        .collect();
    found.sort_by_key(|r| r.start);
    Ok(found)
}

// ---------------------------------------------------------------- globbing

/// Resolve `patterns` (paths or globs relative to `base`) to existing files,
/// sorted and deduplicated. A literal path that is not a file, and a glob that
/// matches nothing, are errors.
pub fn expand(base: &Path, patterns: &[String]) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = Vec::new();
    for pattern in patterns {
        check_pattern(pattern)?;
        let found = if pattern.contains(['*', '?']) {
            let parts: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
            let mut out = Vec::new();
            walk(base, &parts, &mut out)?;
            if out.is_empty() {
                bail!("version_files `{pattern}`: matches no file");
            }
            out
        } else {
            let path = base.join(pattern);
            if !path.is_file() {
                bail!(
                    "version_files `{pattern}`: {} is not a file",
                    path.display()
                );
            }
            vec![path]
        };
        files.extend(found);
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn check_pattern(pattern: &str) -> Result<()> {
    if pattern.trim().is_empty() {
        bail!("version_files: empty entry");
    }
    let path = Path::new(pattern);
    if path.is_absolute() || path.components().any(|c| matches!(c, Component::Prefix(_))) {
        bail!("version_files `{pattern}`: must be relative to cram.toml");
    }
    if pattern.contains(['*', '?'])
        && path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        bail!("version_files `{pattern}`: globs cannot contain `.` or `..`");
    }
    Ok(())
}

fn walk(dir: &Path, parts: &[&str], out: &mut Vec<PathBuf>) -> Result<()> {
    let Some((first, rest)) = parts.split_first() else {
        return Ok(());
    };
    if *first == "**" {
        // Zero directories, then each subdirectory.
        walk(dir, rest, out)?;
        for entry in read_dir_sorted(dir)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if is_dir && !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()) {
                walk(&entry.path(), parts, out)?;
            }
        }
        return Ok(());
    }
    if !first.contains(['*', '?']) {
        let next = dir.join(first);
        return descend(&next, rest, out);
    }
    for entry in read_dir_sorted(dir)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if wildcard(first, &name) {
            descend(&entry.path(), rest, out)?;
        }
    }
    Ok(())
}

fn descend(path: &Path, rest: &[&str], out: &mut Vec<PathBuf>) -> Result<()> {
    if rest.is_empty() {
        if path.is_file() {
            out.push(path.to_path_buf());
        }
        Ok(())
    } else if path.is_dir() {
        walk(path, rest, out)
    } else {
        Ok(())
    }
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<std::fs::DirEntry>> {
    let mut entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries.collect::<std::io::Result<Vec<_>>>(),
        // A directory a glob names that does not exist simply matches nothing.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => Err(e),
    }
    .with_context(|| format!("reading {}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}

/// `*` (any run of characters) and `?` (one character) against one path
/// segment. A leading `.` must be matched explicitly.
fn wildcard(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp + 1;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

// ---------------------------------------------------------------- planning

/// One file's new content, computed but not yet written.
pub struct Rewrite {
    pub path: PathBuf,
    pub old_text: String,
    pub new_text: String,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The files `patterns` name, minus the manifest itself (which `cram bump`
/// rewrites through `toml_edit`, and which a line-based rewrite would corrupt
/// by also touching other apps' versions).
fn resolve(base: &Path, manifest: &Path, patterns: &[String]) -> Result<Vec<PathBuf>> {
    let manifest = std::fs::canonicalize(manifest).ok();
    Ok(expand(base, patterns)?
        .into_iter()
        .filter(|p| std::fs::canonicalize(p).ok() != manifest)
        .collect())
}

/// Compute the rewrite of every version file from `old` to `new`. Fails, with
/// every offending file listed, when any file does not carry `old`.
pub fn plan(
    base: &Path,
    manifest: &Path,
    patterns: &[String],
    old: &str,
    new: &str,
) -> Result<Vec<Rewrite>> {
    let mut rewrites = Vec::new();
    let mut problems = Vec::new();
    for path in resolve(base, manifest, patterns)? {
        let shown = path
            .strip_prefix(base)
            .unwrap_or(&path)
            .display()
            .to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                problems.push(format!("{shown}: {e}"));
                continue;
            }
        };
        match locate_file(&path, &text, old) {
            Ok(ranges) if ranges.is_empty() => {
                problems.push(format!("{shown}: no occurrence of version {old}"))
            }
            Ok(ranges) => rewrites.push(Rewrite {
                new_text: splice(&text, &ranges, new),
                old_text: text,
                path,
            }),
            Err(e) => problems.push(format!("{shown}: {e}")),
        }
    }
    if !problems.is_empty() {
        bail!(
            "cannot bump version_files, nothing was written:\n  {}",
            problems.join("\n  ")
        );
    }
    Ok(rewrites)
}

/// Files in `patterns` that do not carry `version`, described one per entry.
pub fn drift(
    base: &Path,
    manifest: &Path,
    patterns: &[String],
    version: &str,
) -> Result<Vec<String>> {
    let mut drifted = Vec::new();
    for path in resolve(base, manifest, patterns)? {
        let shown = path
            .strip_prefix(base)
            .unwrap_or(&path)
            .display()
            .to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                drifted.push(format!("{shown}: {e}"));
                continue;
            }
        };
        match locate_file(&path, &text, version) {
            Ok(ranges) if ranges.is_empty() => {
                drifted.push(format!("{shown}: does not carry version {version}"))
            }
            Ok(_) => {}
            Err(e) => drifted.push(format!("{shown}: {e}")),
        }
    }
    Ok(drifted)
}

// ---------------------------------------------------------------- writing

fn stage_path(path: &Path) -> PathBuf {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    dir.join(format!(
        ".{}.cram-bump.{}.tmp",
        file_name(path),
        std::process::id()
    ))
}

/// Write every rewrite, all or nothing as far as a filesystem allows: each new
/// content is first staged next to its file (keeping the file's permissions),
/// and only when every stage succeeded are they renamed into place. A rename
/// that fails restores the files already replaced.
pub fn apply(rewrites: &[Rewrite]) -> Result<()> {
    // Resolve symlinks so the rename replaces the target, not the link.
    let targets: Vec<PathBuf> = rewrites
        .iter()
        .map(|r| std::fs::canonicalize(&r.path).unwrap_or_else(|_| r.path.clone()))
        .collect();
    let staged: Vec<PathBuf> = targets.iter().map(|t| stage_path(t)).collect();

    let cleanup = |paths: &[PathBuf]| {
        for p in paths {
            let _ = std::fs::remove_file(p);
        }
    };
    for ((rewrite, target), tmp) in rewrites.iter().zip(&targets).zip(&staged) {
        let result = std::fs::write(tmp, &rewrite.new_text)
            .and_then(|()| std::fs::set_permissions(tmp, std::fs::metadata(target)?.permissions()));
        if let Err(e) = result {
            cleanup(&staged);
            return Err(e).with_context(|| format!("staging {}", target.display()));
        }
    }
    for (i, (target, tmp)) in targets.iter().zip(&staged).enumerate() {
        if let Err(e) = std::fs::rename(tmp, target) {
            for (done, rewrite) in targets[..i].iter().zip(rewrites) {
                let _ = crate::atomic::write(done, rewrite.old_text.as_bytes());
            }
            cleanup(&staged[i..]);
            return Err(e).with_context(|| format!("installing {}", target.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
