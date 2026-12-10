use fontcapsule::authoring::Point;
use fontcapsule::decode::DecodeLimits;
use fontcapsule::preview::FillRule;
use fontcapsule::resolve::{DependencyLimits, ResolveLimits};
use fontcapsule::validate::{AuditLimits, GeometryPolicy, Selection};
use fontcapsule::wire::{Code, Fault, Result};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::str::FromStr;

pub struct Arguments {
    positionals: VecDeque<OsString>,
    options: BTreeMap<String, Vec<Option<OsString>>>,
}

/// Options that may be supplied more than once.
const REPEATABLE_OPTIONS: &[&str] = &["source", "sources"];

impl Arguments {
    pub fn parse(mut tokens: impl Iterator<Item = OsString>) -> Result<Self> {
        let mut positionals = VecDeque::new();
        let mut options = BTreeMap::new();
        let mut literal = false;
        while let Some(token) = tokens.next() {
            if literal {
                positionals.push_back(token);
                continue;
            }
            if token == "--" {
                literal = true;
                continue;
            }
            let option = token.to_str().and_then(|text| text.strip_prefix("--"));
            let Some(key) = option else {
                positionals.push_back(token);
                continue;
            };
            let value = match key {
                "strict" | "details" | "causes" | "normalized" | "even-odd" | "reject-zero-area"
                | "reject-stationary" | "preserve-namespaces" | "preserve-sources"
                | "preserve-origins" | "namespace-merge" | "with-provenance" => None,
                _ => {
                    let value = tokens.next().filter(|value| {
                        !value.to_str().is_some_and(|text| text.starts_with("--"))
                    });
                    Some(value.ok_or_else(|| input(format!("missing value for --{key}")))?)
                }
            };
            let entry = options.entry(key.to_owned()).or_insert_with(Vec::new);
            if !REPEATABLE_OPTIONS.contains(&key) && !entry.is_empty() {
                return Err(input(format!("duplicate option --{key}")));
            }
            entry.push(value);
        }
        Ok(Self { positionals, options })
    }

    fn positional(&mut self, label: &str) -> Result<OsString> {
        self.positionals.pop_front().ok_or_else(|| input(format!("missing {label}")))
    }

    pub fn path(&mut self, label: &str) -> Result<PathBuf> {
        Ok(PathBuf::from(self.positional(label)?))
    }

    pub fn paths(&mut self, maximum: usize) -> Result<Vec<PathBuf>> {
        if self.positionals.len() > maximum {
            return Err(Fault::new(Code::Budget, "too many source paths"));
        }
        Ok(self.positionals.drain(..).map(PathBuf::from).collect())
    }

    pub fn id(&mut self) -> Result<u32> {
        let token = self.positional("glyph ID")?;
        parse_id(token.to_str().ok_or_else(|| input("invalid glyph ID"))?)
    }

    pub fn text(&mut self, label: &str) -> Result<String> {
        let token = self.positional(label)?;
        token
            .into_string()
            .map_err(|_| input(format!("{label} requires a UTF-8 value")))
    }

    pub fn remaining_strings(&mut self, maximum: usize) -> Result<Vec<String>> {
        if self.positionals.len() > maximum {
            return Err(Fault::new(Code::Budget, "too many positional arguments"));
        }
        self.positionals
            .drain(..)
            .map(|token| {
                token
                    .into_string()
                    .map_err(|_| input("positional arguments must be UTF-8"))
            })
            .collect()
    }

    pub fn target_units(&mut self) -> Result<u16> {
        let raw = self.positional("target design units")?;
        raw.to_str()
            .and_then(|value| value.parse().ok())
            .filter(|units| (16..=16_384).contains(units))
            .ok_or_else(|| input("target design units must be in 16..=16384"))
    }

    pub fn points(&mut self, maximum: usize) -> Result<Vec<Point>> {
        let coordinates = self.value("at")?.ok_or_else(|| input("sample needs --at X,Y;X,Y"))?;
        let mut points = Vec::new();
        for entry in coordinates.split(';') {
            if points.len() >= maximum {
                return Err(Fault::new(Code::Budget, "too many sample points"));
            }
            let (x, y) = entry.split_once(',').ok_or_else(|| input("sample point must be X,Y"))?;
            let parse = |text: &str| text.parse().map_err(|_| input("sample coordinate needs an integer"));
            points.push(Point::checked(parse(x)?, parse(y)?)?);
        }
        Ok(points)
    }

    fn value(&mut self, key: &str) -> Result<Option<String>> {
        self.options
            .remove(key)
            .and_then(|values| values.into_iter().next().flatten())
            .map(|value| {
                value.into_string().map_err(|_| input(format!("--{key} requires a UTF-8 value")))
            })
            .transpose()
    }

    /// Remove a repeatable string option and return every supplied value in order.
    pub fn values(&mut self, key: &str) -> Result<Vec<String>> {
        let Some(values) = self.options.remove(key) else {
            return Ok(Vec::new());
        };
        values
            .into_iter()
            .map(|value| match value {
                Some(value) => value
                    .into_string()
                    .map_err(|_| input(format!("--{key} requires UTF-8 values"))),
                None => Err(input(format!("--{key} requires a value"))),
            })
            .collect()
    }

    pub fn number<T: FromStr>(&mut self, key: &str, default: T) -> Result<T> {
        match self.value(key)? {
            Some(text) => text.parse().map_err(|_| input(format!("invalid numeric value for --{key}"))),
            None => Ok(default),
        }
    }

    pub fn flag(&mut self, key: &str) -> bool {
        self.options.remove(key).is_some()
    }

    pub fn ids(&mut self) -> Result<Option<Vec<u32>>> {
        self.value("ids")?
            .map(|value| {
                let mut ids = Vec::new();
                for id in value.split(',') {
                    if ids.len() == 65_536 {
                        return Err(Fault::new(Code::Budget, "too many requested glyph IDs"));
                    }
                    ids.push(parse_id(id)?);
                }
                Ok(ids)
            })
            .transpose()
    }

    pub fn required_ids(&mut self) -> Result<Vec<u32>> {
        self.ids()?.ok_or_else(|| input("this command needs --ids ID,..."))
    }

    pub fn selection(&mut self) -> Result<Selection> {
        match (self.ids()?, self.value("range")?) {
            (None, None) => Ok(Selection::All),
            (Some(ids), None) => Ok(Selection::Ids(ids)),
            (None, Some(range)) => {
                let (first, last) = range
                    .split_once(':')
                    .ok_or_else(|| input("--range needs FIRST:LAST"))?;
                let first = parse_id(first)?;
                let last = parse_id(last)?;
                if first > last {
                    return Err(input("range start must not exceed its end"));
                }
                Ok(Selection::Interval { first, last })
            }
            (Some(_), Some(_)) => Err(input("choose --ids or --range")),
        }
    }

    pub fn decode_limits(&mut self) -> Result<DecodeLimits> {
        let defaults = DecodeLimits::default();
        Ok(DecodeLimits {
            package_bytes: self.number("package-bytes", defaults.package_bytes)?,
            record_bytes: self.number("record-bytes", defaults.record_bytes)?,
            records: self.number("records", defaults.records)?,
            ..defaults
        })
    }

    pub fn resolve_limits(&mut self) -> Result<ResolveLimits> {
        let defaults = ResolveLimits::default();
        Ok(ResolveLimits {
            depth: self.number("depth", defaults.depth)?,
            visits: self.number("visits", defaults.visits)?,
            commands: self.number("commands", defaults.commands)?,
            transform_points: self.number("transforms", defaults.transform_points)?,
            payload_bytes: self.number("payload-bytes", defaults.payload_bytes)?,
        })
    }

    pub fn dependency_limits(&mut self) -> Result<DependencyLimits> {
        let defaults = DependencyLimits::default();
        Ok(DependencyLimits {
            nodes: self.number("nodes", defaults.nodes)?,
            edges: self.number("edges", defaults.edges)?,
            payload_bytes: self.number("payload-bytes", defaults.payload_bytes)?,
        })
    }

    pub fn geometry(&mut self) -> Result<GeometryPolicy> {
        let defaults = GeometryPolicy::default();
        let max_extent = self.number("extent", defaults.max_extent)?;
        if max_extent < 0 {
            return Err(input("--extent must be nonnegative"));
        }
        Ok(GeometryPolicy {
            max_extent,
            reject_zero_area: self.flag("reject-zero-area"),
            reject_stationary: self.flag("reject-stationary"),
            max_contours: self.number("max-contours", defaults.max_contours)?,
        })
    }

    pub fn audit_limits(&mut self) -> Result<AuditLimits> {
        let defaults = AuditLimits::default();
        Ok(AuditLimits {
            roots: self.number("root-limit", defaults.roots)?,
            total_commands: self.number("total-commands", defaults.total_commands)?,
            total_read_bytes: self.number("total-payload-bytes", defaults.total_read_bytes)?,
            total_visits: self.number("total-visits", defaults.total_visits)?,
            resolve: self.resolve_limits()?,
            geometry: self.geometry()?,
        })
    }

    pub fn fill(&mut self) -> FillRule {
        if self.flag("even-odd") { FillRule::EvenOdd } else { FillRule::Nonzero }
    }

    pub fn finish(self) -> Result<()> {
        if let Some(extra) = self.positionals.front() {
            return Err(input(format!("unexpected argument {}", extra.to_string_lossy())));
        }
        if let Some((key, _)) = self.options.first_key_value() {
            return Err(input(format!("unsupported option --{key}")));
        }
        Ok(())
    }
}

fn parse_id(text: &str) -> Result<u32> {
    text.parse::<u32>().ok().filter(|&id| id > 0)
        .ok_or_else(|| input(format!("invalid glyph ID {text}")))
}

fn input(detail: impl Into<String>) -> Fault {
    Fault::new(Code::Input, detail)
}
