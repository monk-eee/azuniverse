//! The README's `az*` family table is rendered from `docs/family.toml`, and the
//! product versions that other pages link to must match that file. The README
//! crate matrix is the one list of workspace packages.
//!
//! Run `cargo test -p azuniverse --test family_table -- --ignored` to rewrite the table.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const START: &str =
    "<!-- family-table:start: generated from docs/family.toml, see CONTRIBUTING.md -->";
const END: &str = "<!-- family-table:end -->";
const GITHUB: &str = "https://github.com/monk-eee";
/// Pages that link to product releases; the changelog and ADRs keep history.
const VERSIONED_PAGES: &[&str] = &[
    "README.md",
    "docs/local-stack.md",
    "docs/workbench-container.md",
    "examples/local-stack/README.md",
    "crates/azuniverse/README.md",
    "crates/azuniverse-ui/README.md",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> TestResult<String> {
    Ok(fs::read_to_string(root().join(path))?.replace("\r\n", "\n"))
}

fn family() -> TestResult<Table> {
    Ok(read("docs/family.toml")?.parse::<Table>()?)
}

fn text<'a>(table: &'a Table, key: &str) -> TestResult<&'a str> {
    table
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("docs/family.toml: missing text `{key}`").into())
}

fn number(table: &Table, key: &str) -> TestResult<i64> {
    table
        .get(key)
        .and_then(Value::as_integer)
        .ok_or_else(|| format!("docs/family.toml: missing number `{key}`").into())
}

fn flag(table: &Table, key: &str) -> bool {
    table.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn products(family: &Table) -> TestResult<Vec<&Table>> {
    family
        .get("product")
        .and_then(Value::as_array)
        .ok_or("docs/family.toml: no [[product]]")?
        .iter()
        .map(|product| {
            product
                .as_table()
                .ok_or_else(|| "[[product]] must be a table".into())
        })
        .collect()
}

fn released(family: &Table) -> TestResult<Vec<&Table>> {
    Ok(products(family)?
        .into_iter()
        .filter(|product| !flag(product, "planned") && !flag(product, "unreleased"))
        .collect())
}

fn version_key(requirement: &str) -> Vec<u64> {
    requirement
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// "`=0.3.7`: `clock`, `http`; `=0.3.1`: `faults`", newest requirement first.
fn pin_groups(product: &Table, key: &str, label: &str) -> TestResult<Vec<String>> {
    let Some(pins) = product.get(key) else {
        return Ok(Vec::new());
    };
    let pins = pins
        .as_table()
        .ok_or_else(|| format!("`{key}` must be a table"))?;
    let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, requirement) in pins {
        let requirement = requirement
            .as_str()
            .ok_or_else(|| format!("`{key}.{name}` must be text"))?;
        groups.entry(requirement).or_default().push(name);
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(requirement, _)| std::cmp::Reverse(version_key(requirement)));
    Ok(groups
        .into_iter()
        .map(|(requirement, mut names)| {
            names.sort_unstable();
            let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
            format!("{label}`{requirement}`: {}", names.join(", "))
        })
        .collect())
}

fn pins_cell(product: &Table, normal: &str, dev: &str) -> TestResult<String> {
    let mut groups = pin_groups(product, normal, "")?;
    groups.extend(pin_groups(product, dev, "dev ")?);
    Ok(groups.join("; "))
}

fn release_link(name: &str, version: &str) -> String {
    format!("[{version}]({GITHUB}/{name}/releases/tag/v{version})")
}

/// Archives, Homebrew and image channels, in that order.
fn binary_channels(name: &str, entry: &Table) -> TestResult<Vec<String>> {
    let mut channels = Vec::new();
    let archives = number(entry, "archives")?;
    if archives > 0 {
        channels.push(format!("{archives} native archives"));
    }
    if flag(entry, "homebrew") {
        channels.push(format!("Homebrew (`monk-eee/tap/{name}`)"));
    }
    if flag(entry, "image") {
        channels.push("`ghcr.io` image".to_owned());
    }
    Ok(channels)
}

fn platform_row(platform: &Table) -> TestResult<String> {
    let name = text(platform, "repo")?;
    let release = text(platform, "release")?;
    let main = text(platform, "main")?;
    let mut channels = vec![format!(
        "{} of {} packages on crates.io",
        number(platform, "crates_io")?,
        number(platform, "packages")?,
    )];
    channels.extend(binary_channels(name, platform)?);
    let mut cell = format!("{}: {}", release_link(name, release), channels.join(", "));
    if main != release {
        cell.push_str(&format!("; `main` prepares {main}"));
    }
    Ok(format!(
        "| **[`{name}`]({GITHUB}/{name})** *(this repo)* | {} | {} | {} | {cell} | No dependency on product crates |",
        text(platform, "service")?,
        text(platform, "surface")?,
        text(platform, "ports")?,
    ))
}

fn product_row(product: &Table) -> TestResult<String> {
    let (service, surface, ports) = (
        text(product, "service")?,
        text(product, "surface")?,
        text(product, "ports")?,
    );
    if flag(product, "planned") {
        let title = text(product, "title")?;
        return Ok(format!(
            "| *(future)* {title} | **{service}** | {surface} | {ports} | Not released | Planned |"
        ));
    }
    let name = text(product, "name")?;
    if flag(product, "unreleased") {
        let pins = pins_cell(product, "main_pins", "main_dev_pins")?;
        return Ok(format!(
            "| **[`{name}`]({GITHUB}/{name})** | **{service}** | {surface} | {ports} | Not released yet | `main`: {pins} |"
        ));
    }
    let release = text(product, "release")?;
    let mut channels = Vec::new();
    if flag(product, "crates_io") {
        channels.push(match product.get("crate").and_then(Value::as_str) {
            Some(package) if package != name => format!("crates.io (`{package}`)"),
            _ => "crates.io".to_owned(),
        });
    }
    channels.extend(binary_channels(name, product)?);
    let mut cell = release_link(name, release);
    if !channels.is_empty() {
        cell.push_str(&format!(": {}", channels.join(", ")));
    }
    let mut pins = pins_cell(product, "pins", "dev_pins")?;
    if product.contains_key("main_pins") || product.contains_key("main_dev_pins") {
        pins.push_str(&format!(
            "<br>`main`: {}",
            pins_cell(product, "main_pins", "main_dev_pins")?
        ));
    }
    Ok(format!(
        "| **[`{name}`]({GITHUB}/{name})** | **{service}** | {surface} | {ports} | {cell} | {pins} |"
    ))
}

fn render(family: &Table) -> TestResult<String> {
    let released = released(family)?;
    let mut lines =
        vec!["The table lists direct Azuniverse pins from the tagged manifests for".to_owned()];
    for (index, product) in released.iter().enumerate() {
        let (name, release) = (text(product, "name")?, text(product, "release")?);
        let manifest = product
            .get("manifest")
            .and_then(Value::as_str)
            .unwrap_or("Cargo.toml");
        let end = match released.len() - index {
            1 => ".",
            2 => " and",
            _ => ",",
        };
        lines.push(format!(
            "[{} {release}]({GITHUB}/{name}/blob/v{release}/{manifest}){end}",
            text(product, "title")?
        ));
    }
    lines.push(String::new());
    lines.push(
        "| Subservice | Azure service emulated | Protocol & feature surface | Default ports | Latest release | Azuniverse pins at that release |"
            .to_owned(),
    );
    lines.push("| --- | --- | --- | --- | --- | --- |".to_owned());
    let platform = family
        .get("platform")
        .and_then(Value::as_table)
        .ok_or("docs/family.toml: no [platform]")?;
    lines.push(platform_row(platform)?);
    for product in products(family)? {
        lines.push(product_row(product)?);
    }
    Ok(lines.join("\n"))
}

fn splice(readme: &str, block: &str) -> TestResult<String> {
    let (before, table) = readme
        .split_once(START)
        .ok_or("README.md: missing family-table start marker")?;
    let (_, after) = table
        .split_once(END)
        .ok_or("README.md: missing family-table end marker")?;
    if table.contains(START) || before.contains(END) || after.contains(END) {
        return Err("README.md: duplicate or misplaced family-table markers".into());
    }
    Ok(format!("{before}{START}\n{block}\n{END}{after}"))
}

/// Where a product version appears in a page.
struct Reference {
    at: Range<usize>,
    version: String,
}

/// The `X.Y.Z` at the start of `rest`, if there is one.
fn leading_version(rest: &str) -> Option<&str> {
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let version = rest[..end].trim_end_matches('.');
    let parts: Vec<&str> = version.split('.').collect();
    (parts.len() == 3 && parts.iter().all(|part| !part.is_empty())).then_some(version)
}

/// Each `monk-eee/<name>` link with a version, such as a tag, image or action, and
/// each `<Title> X.Y.Z` or `<Title> vX.Y.Z` in prose. A version followed by
/// ` or newer` is a minimum rather than a release, so it is left out.
fn references(page: &str, name: &str, title: &str) -> Vec<Reference> {
    const LINKS: &[&str] = &[
        "/blob/v",
        "/tree/v",
        "/releases/tag/v",
        "/releases/download/v",
        "@v",
        ":",
    ];
    const PROSE: &[&str] = &["v", ""];
    let link = format!("monk-eee/{name}");
    let prose = format!("{title} ");
    let candidates = page
        .match_indices(&link)
        .map(|(index, _)| (index + link.len(), LINKS))
        .chain(
            page.match_indices(&prose)
                .map(|(index, _)| (index + prose.len(), PROSE)),
        );
    let mut found = Vec::new();
    for (after, prefixes) in candidates {
        let Some((start, version)) = prefixes.iter().find_map(|prefix| {
            page[after..]
                .strip_prefix(prefix)
                .and_then(leading_version)
                .map(|version| (after + prefix.len(), version))
        }) else {
            continue;
        };
        let end = start + version.len();
        if !page[end..].starts_with(" or newer") {
            found.push(Reference {
                at: start..end,
                version: version.to_owned(),
            });
        }
    }
    found.sort_by_key(|reference| reference.at.start);
    found
}

/// The `[[tested]]` entries: a page that names the release something was tested
/// with, which stays put when a newer release ships.
fn tested(family: &Table) -> TestResult<Vec<(&str, &str, &str)>> {
    let Some(entries) = family.get("tested") else {
        return Ok(Vec::new());
    };
    entries
        .as_array()
        .ok_or("docs/family.toml: `tested` must be [[tested]]")?
        .iter()
        .map(|entry| {
            let entry = entry.as_table().ok_or("[[tested]] must be a table")?;
            if text(entry, "why")?.trim().is_empty() {
                return Err("[[tested]]: `why` must say why the version stays".into());
            }
            Ok((
                text(entry, "page")?,
                text(entry, "product")?,
                text(entry, "version")?,
            ))
        })
        .collect()
}

/// `page` with each product version set to that product's latest release, except
/// the `[[tested]]` ones, and a line for each version it replaced.
fn retarget(family: &Table, path: &str, page: &str) -> TestResult<(String, Vec<String>)> {
    let tested = tested(family)?;
    let mut edits = Vec::new();
    for product in released(family)? {
        let (name, title, release) = (
            text(product, "name")?,
            text(product, "title")?,
            text(product, "release")?,
        );
        for reference in references(page, name, title) {
            let exempt = tested.contains(&(path, name, reference.version.as_str()));
            if reference.version != release && !exempt {
                let stale = format!("{path}: {name} {}, released {release}", reference.version);
                edits.push((reference.at, release, stale));
            }
        }
    }
    edits.sort_by_key(|(at, _, _)| std::cmp::Reverse(at.start));
    let mut page = page.to_owned();
    let mut stale = Vec::new();
    for (at, release, line) in edits {
        page.replace_range(at, release);
        stale.push(line);
    }
    stale.reverse();
    Ok((page, stale))
}

#[test]
fn launch_entries_name_released_family_products() -> TestResult {
    let family = family()?;
    let released = released(&family)?;
    for profile in azuniverse_discovery::LAUNCH_PROFILES {
        assert!(
            released
                .iter()
                .any(|product| text(product, "name").is_ok_and(|name| name == profile.name)),
            "launch entry `{}` isn't a released [[product]] in docs/family.toml",
            profile.name
        );
    }
    Ok(())
}

#[test]
fn readme_family_table_matches_docs_family_toml() -> TestResult {
    let readme = read("README.md")?;
    let expected = splice(&readme, &render(&family()?)?)?;
    assert!(
        readme == expected,
        "README.md's family table differs from docs/family.toml; run \
         `cargo test -p azuniverse --test family_table -- --ignored` to rewrite it"
    );
    Ok(())
}

#[test]
#[ignore = "rewrites README.md's table and the product versions in VERSIONED_PAGES"]
fn write_readme_family_table() -> TestResult {
    let family = family()?;
    let mut changes = Vec::new();
    for page in VERSIONED_PAGES {
        let content = read(page)?;
        let updated = updated_page(&family, page, &content)?;
        if updated != content {
            changes.push((page, updated));
        }
    }
    for (page, content) in changes {
        fs::write(root().join(page), content)?;
    }
    Ok(())
}

fn updated_page(family: &Table, path: &str, content: &str) -> TestResult<String> {
    let retargeted = retarget(family, path, content)?.0;
    if path == "README.md" {
        splice(&retargeted, &render(family)?)
    } else {
        Ok(retargeted)
    }
}

#[test]
fn pages_name_the_released_product_versions() -> TestResult {
    let family = family()?;
    let mut stale = Vec::new();
    for page in VERSIONED_PAGES {
        stale.extend(retarget(&family, page, &read(page)?)?.1);
    }
    assert!(
        stale.is_empty(),
        "update docs/family.toml, then run \
         `cargo test -p azuniverse --test family_table -- --ignored` and check each claim:\n{}",
        stale.join("\n")
    );
    Ok(())
}

#[test]
fn each_tested_version_is_still_named() -> TestResult {
    let family = family()?;
    for (page, product, version) in tested(&family)? {
        assert!(
            VERSIONED_PAGES.contains(&page),
            "[[tested]] {page} is not checked"
        );
        let entry = released(&family)?
            .into_iter()
            .find(|entry| text(entry, "name").ok() == Some(product))
            .ok_or_else(|| format!("[[tested]] names no released product `{product}`"))?;
        let named = references(&read(page)?, product, text(entry, "title")?)
            .iter()
            .any(|reference| reference.version == version);
        assert!(
            named,
            "{page} no longer names {product} {version}; remove its [[tested]]"
        );
    }
    Ok(())
}

#[test]
fn retarget_updates_links_and_prose_but_not_tested_or_minimum_versions() -> TestResult {
    let family: Table = "[[product]]\nname = \"azbus\"\ntitle = \"Azbus\"\nrelease = \"0.2.1\"\n\
                         [[tested]]\npage = \"p.md\"\nproduct = \"azbus\"\nversion = \"0.1.0\"\n\
                         why = \"a test\""
        .parse()?;
    let page = "Azbus 0.2.0 at monk-eee/azbus/tree/v0.2.0, Azbus v0.1.9, \
                Azbus 0.1.0, Azbus 0.1.1 or newer.";
    let (retargeted, stale) = retarget(&family, "p.md", page)?;
    assert_eq!(
        retargeted,
        "Azbus 0.2.1 at monk-eee/azbus/tree/v0.2.1, Azbus v0.2.1, \
         Azbus 0.1.0, Azbus 0.1.1 or newer."
    );
    assert_eq!(stale.len(), 3);
    assert_eq!(retarget(&family, "other.md", "Azbus 0.1.0")?.1.len(), 1);
    Ok(())
}

#[test]
fn a_changed_pin_changes_the_table() -> TestResult {
    let original = family()?;
    let mut changed = original.clone();
    let Some(Value::Array(products)) = changed.get_mut("product") else {
        return Err("no products".into());
    };
    let Some(Value::Table(first)) = products.first_mut() else {
        return Err("no first product".into());
    };
    first.insert(
        "pins".to_owned(),
        Value::Table(Table::from_iter([(
            "clock".to_owned(),
            Value::from("=9.9.9"),
        )])),
    );
    let rendered = render(&changed)?;
    assert_ne!(render(&original)?, rendered);
    assert!(rendered.contains("`=9.9.9`: `clock`"));
    Ok(())
}

#[test]
fn an_unreleased_product_shows_its_main_pins_and_no_version() -> TestResult {
    let family: Table = "[platform]\nrepo = \"azuniverse\"\nservice = \"s\"\nsurface = \"f\"\n\
                         ports = \"p\"\nrelease = \"1.0.0\"\nmain = \"1.0.0\"\npackages = 1\n\
                         crates_io = 1\narchives = 0\n\
                         [[product]]\nname = \"azredit\"\ntitle = \"Azredit\"\n\
                         service = \"Redis\"\nsurface = \"RESP\"\nports = \"`6380`\"\n\
                         unreleased = true\nmain_pins = { identity = \"=1.0.0\" }"
        .parse()?;
    let rendered = render(&family)?;
    assert!(rendered.contains("| Not released yet | `main`: `=1.0.0`: `identity` |"));
    assert!(!rendered.contains("/azredit/releases/"));
    assert!(released(&family)?.is_empty());
    Ok(())
}

#[test]
fn a_product_links_the_manifest_that_holds_its_pins() -> TestResult {
    let family: Table = "[platform]\nrepo = \"azuniverse\"\nservice = \"s\"\nsurface = \"f\"\n\
                         ports = \"p\"\nrelease = \"1.0.0\"\nmain = \"1.0.0\"\npackages = 1\n\
                         crates_io = 1\narchives = 0\n\
                         [[product]]\nname = \"azredit\"\ntitle = \"Azredit\"\n\
                         manifest = \"checker/Cargo.toml\"\nservice = \"Redis\"\n\
                         surface = \"RESP\"\nports = \"`6380`\"\nrelease = \"0.1.0\"\narchives = 0"
        .parse()?;
    assert!(render(&family)?.contains("/azredit/blob/v0.1.0/checker/Cargo.toml"));
    Ok(())
}

#[test]
fn regenerating_a_release_updates_the_table_and_image_but_not_tested_versions() -> TestResult {
    let mut family = family()?;
    let Some(Value::Array(products)) = family.get_mut("product") else {
        return Err("no products".into());
    };
    let azuifer = products
        .iter_mut()
        .filter_map(Value::as_table_mut)
        .find(|product| product.get("name").and_then(Value::as_str) == Some("azuifer"))
        .ok_or("no Azuifer")?;
    azuifer.insert("release".to_owned(), Value::from("99.0.0"));

    let readme = updated_page(&family, "README.md", &read("README.md")?)?;
    assert!(readme.contains("/azuifer/releases/tag/v99.0.0"));
    assert!(readme.contains("image: ghcr.io/monk-eee/azuifer:99.0.0"));
    assert_eq!(updated_page(&family, "README.md", &readme)?, readme);

    let path = "crates/azuniverse-ui/README.md";
    let readme = read(path)?;
    assert_eq!(updated_page(&family, path, &readme)?, readme);
    Ok(())
}

#[test]
fn references_find_tags_images_actions_and_prose() {
    let page = "ghcr.io/monk-eee/azbus:0.2.0 monk-eee/azbus@v0.1.9, \
                monk-eee/azbus/blob/v0.1.8/README.md monk-eee/azbus/releases/latest monk-eee/azbus-x \
                Azbus 0.1.7 accepts it, Azbus v0.1.6. Azbus 0.1.5 or newer. Azbus is 1.0.";
    assert_eq!(
        versions(page, "azbus", "Azbus"),
        ["0.2.0", "0.1.9", "0.1.8", "0.1.7", "0.1.6"]
    );
}

fn versions(page: &str, name: &str, title: &str) -> Vec<String> {
    references(page, name, title)
        .into_iter()
        .map(|reference| reference.version)
        .collect()
}

#[test]
fn binary_channels_follow_the_data() -> TestResult {
    let entry: Table = "archives = 6\nhomebrew = true\nimage = false".parse()?;
    assert_eq!(
        binary_channels("azbus", &entry)?,
        ["6 native archives", "Homebrew (`monk-eee/tap/azbus`)"]
    );
    let entry: Table = "archives = 0\nimage = true".parse()?;
    assert_eq!(binary_channels("azbus", &entry)?, ["`ghcr.io` image"]);
    Ok(())
}

#[test]
fn pins_are_grouped_newest_first() -> TestResult {
    let product: Table = "pins = { tls = \"=0.3.9\", clock = \"=0.3.10\", seed = \"=0.3.9\" }\n\
                          dev_pins = { bench = \"=0.3.9\" }"
        .parse()?;
    assert_eq!(
        pins_cell(&product, "pins", "dev_pins")?,
        "`=0.3.10`: `clock`; `=0.3.9`: `seed`, `tls`; dev `=0.3.9`: `bench`"
    );
    Ok(())
}

fn crate_matrix(readme: &str) -> TestResult<Vec<String>> {
    let section = readme
        .split("\n## Crates\n")
        .nth(1)
        .ok_or("README.md: missing `## Crates`")?;
    let section = section.split("\n## ").next().unwrap_or(section);
    Ok(section
        .lines()
        .filter_map(|line| line.strip_prefix("| [`"))
        .filter_map(|row| row.split_once("`](crates/"))
        .map(|(name, rest)| {
            let linked = rest.split(')').next().unwrap_or_default();
            if linked == name {
                name.to_owned()
            } else {
                format!("{name} -> crates/{linked}")
            }
        })
        .collect())
}

/// Other pages link to the README crate matrix instead of keeping their own
/// package list, so the matrix must name every workspace member exactly once.
#[test]
fn readme_crate_matrix_lists_every_workspace_member() -> TestResult {
    let manifest: Table = read("Cargo.toml")?.parse()?;
    let mut members: Vec<String> = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("members"))
        .and_then(Value::as_array)
        .ok_or("Cargo.toml: no workspace.members")?
        .iter()
        .filter_map(Value::as_str)
        .map(|member| member.trim_start_matches("crates/").to_owned())
        .collect();
    let mut listed = crate_matrix(&read("README.md")?)?;
    members.sort();
    listed.sort();
    assert_eq!(
        listed, members,
        "README.md `## Crates` must list each workspace member once"
    );
    Ok(())
}

#[test]
fn crate_matrix_reads_only_the_crates_section() -> TestResult {
    let readme = "| [`early`](crates/early) | x |\n## Crates\n\n| Crate |\n| --- |\n\
                  | [`a`](crates/a) | x |\n| [`b`](crates/c) | x |\n## Next\n| [`late`](crates/late) |\n";
    assert_eq!(crate_matrix(readme)?, ["a", "b -> crates/c"]);
    Ok(())
}

/// The Git Explorer example pins a tested Azforge image by digest, so its
/// README follows the compose file rather than the latest release.
#[test]
fn git_explorer_readme_matches_its_pinned_azforge_image() -> TestResult {
    let compose = read("examples/git-explorer/compose.yaml")?;
    let pinned = compose
        .split("# Azforge v")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .ok_or("examples/git-explorer/compose.yaml: no `# Azforge vX.Y.Z` comment")?;
    let readme = read("examples/git-explorer/README.md")?;
    let mentioned = versions(&readme, "azforge", "Azforge");
    assert!(
        !mentioned.is_empty(),
        "the example README links no Azforge version"
    );
    assert!(
        mentioned.iter().all(|version| version == pinned),
        "examples/git-explorer/README.md links Azforge {mentioned:?}, compose.yaml pins {pinned}"
    );
    assert!(readme.contains(&format!("Azforge {pinned}'s")));
    Ok(())
}
