//! `templates/release/scripts/website-version.sh`, the release job that
//! compares an app's website with the released version. Needs `curl` and `perl`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

/// Serves `pages` by path; `{url}` in a body becomes the server's own address.
/// Every other path is a 404.
fn site(pages: &[(&str, &str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let pages: HashMap<String, String> = pages
        .iter()
        .map(|(path, body)| (path.to_string(), body.replace("{url}", &url)))
        .collect();
    std::thread::spawn(move || {
        for sock in listener.incoming().flatten() {
            let mut lines = BufReader::new(&sock).lines();
            let request = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
            let path = request.split(' ').nth(1).unwrap();
            let (status, body) = match pages.get(path) {
                Some(body) => (200, body.as_str()),
                None => (404, ""),
            };
            let _ = write!(
                &sock,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

fn check(tag: &str, sites: &[&str]) -> (Option<i32>, String) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../templates/release/scripts/website-version.sh");
    let Output { status, stdout, .. } = Command::new("bash")
        .arg(script)
        .args(["demo", tag])
        .args(sites)
        .output()
        .unwrap();
    (status.code(), String::from_utf8(stdout).unwrap())
}

const SITEMAP: &[(&str, &str)] = &[
    (
        "/sitemap-index.xml",
        "<sitemapindex><sitemap><loc>{url}/sitemap-0.xml</loc></sitemap></sitemapindex>",
    ),
    (
        "/sitemap-0.xml",
        "<urlset><url><loc>{url}/</loc></url><url><loc>{url}/docs/</loc></url></urlset>",
    ),
];

fn site_with_docs(docs: &str) -> String {
    site(
        &[
            SITEMAP,
            &[("/", "<p>Demo 0.7.0 for Linux</p>"), ("/docs/", docs)],
        ]
        .concat(),
    )
}

#[test]
fn a_page_that_names_an_older_version_is_reported() {
    let url = site_with_docs("<p>Reference for\n<b>demo</b> 0.5.0 (tag <code>demo-v0.5.0</code>)");
    let (code, out) = check("demo-v0.7.0", &[&url]);
    assert_eq!(code, Some(3), "{out}");
    assert!(
        out.contains(&format!(
            "OLD  {url}/docs/ names demo 0.5.0, released is 0.7.0"
        )),
        "{out}"
    );
    assert!(
        out.contains(&format!("ok   {url}/ names demo 0.7.0")),
        "{out}"
    );
}

#[test]
fn a_page_may_tell_its_history_next_to_the_released_version() {
    let url = site_with_docs(
        "<!-- checked with demo 0.4.0 --><script>const v = 'demo 0.4.0'</script>
         <p>This page matches demo 0.7.0. Since demo 0.6.0 it does more.
         demo-extra 0.1.0 and 0.2.0 of something else do not count.",
    );
    for tag in ["demo-v0.7.0", "v0.7.0", "0.7.0"] {
        let (code, out) = check(tag, &[&url]);
        assert_eq!(code, Some(0), "{tag}: {out}");
    }
}

#[test]
fn versions_compare_as_numbers() {
    let url = site_with_docs("demo 0.7.0");
    assert_eq!(check("0.10.0", &[&url]).0, Some(3));
    let url = site(&[("/", "demo 0.10.0")]);
    assert_eq!(check("0.9.0", &[&url]).0, Some(0));
}

#[test]
fn every_site_is_read_and_one_without_a_sitemap_by_its_home_page() {
    let current = site_with_docs("demo 0.7.0");
    let old = site(&[("/", "Runs on demo 0.6.1")]);
    let (code, out) = check("0.7.0", &[&current, &old]);
    assert_eq!(code, Some(3), "{out}");
    assert!(
        out.contains(&format!("OLD  {old}/ names demo 0.6.1")),
        "{out}"
    );
}

#[test]
fn a_site_without_a_version_or_pages_has_nothing_to_compare() {
    for url in [site(&[("/", "Demo, for Linux")]), site(&[])] {
        let (code, out) = check("0.7.0", &[&url]);
        assert_eq!(code, Some(0), "{out}");
        assert!(out.contains("nothing to compare"), "{out}");
    }
}

#[test]
fn a_site_that_does_not_answer_is_not_a_pass() {
    let gone = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", gone.local_addr().unwrap());
    drop(gone);
    assert_eq!(check("0.7.0", &[&url]).0, Some(1));
}
