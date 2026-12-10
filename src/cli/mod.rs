mod args;
mod report;

use args::Arguments;
use fontcapsule::authoring::{
    assemble, canonicalize_glyph, canonicalize_spec, convert_units, encode_package, extract,
    publish_file, read_recipe, write_recipe, AssemblyLimits, DuplicatePolicy, EncodeLimits,
    ExtractLimits, PackageSpec, RecipeLimits, UnitLimits,
};
use fontcapsule::decode::{DecodeLimits, LayoutLimits, Package, PayloadMeter};
use fontcapsule::preview::{render_glyph, render_sheet, GlyphOptions, SheetOptions};
use fontcapsule::resolve::{dependencies, expand, impact, DependencyLimits, ImpactLimits};
use fontcapsule::validate::{
    audit, compare, plan_selection, sample, CauseLimits, CompareLimits, GeometryMode, SampleLimits,
    SamplingOptions, Selection,
};
use fontcapsule::wire::{Code, Fault, Result};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Cursor, Write};

type FilePackage = Package<File>;

const OK: i32 = 0;
const FINDINGS: i32 = 3;

const USAGE: &str = "\
FontCapsule | synthetic outline archive
  pack RECIPE OUTPUT [--strict] [--canonical]
  recipe PACKAGE OUTPUT [--ids ID,... | --range FIRST:LAST] [--canonical]
  canonical PACKAGE OUTPUT
  index PACKAGE [--ids ID,... | --range FIRST:LAST]
  layout PACKAGE [--intervals N] [--owner-links N]
  record PACKAGE ID
  deps PACKAGE --ids ID,...
  impact PACKAGE ID
  expand PACKAGE ID
  audit PACKAGE [--ids ID,... | --range FIRST:LAST] [--details] [--causes]
  preview PACKAGE ID OUTPUT [--padding N] [--even-odd]
  sheet PACKAGE OUTPUT [--ids ID,... | --range FIRST:LAST] [--columns N] [--even-odd]
  sample PACKAGE ID --at X,Y;X,Y [--tolerance-milli N] [--even-odd]
  slice PACKAGE OUTPUT --ids ID,...
  assemble OUTPUT PACKAGE... [--reuse-identical]
  units PACKAGE TARGET_UNITS OUTPUT
  compare LEFT RIGHT [--ids ID,...] [--normalized] [--canonical|--semantic]

`pack --canonical`, `recipe --canonical` and `canonical` publish reproducible
canonical packages: closed line contours start at a deterministic pen point and
collinear same-direction straight runs are merged. Direction stays significant;
reversed traversal, same-line turn-backs and curve edits remain distinct.
`compare --canonical` (alias `--semantic`) judges expanded compounds by the
same canonical semantics; combine with `--normalized` for em-scaled coordinates.
Default `pack` output and default `compare` stay byte-exact and order-sensitive.

Read limits: --package-bytes N --record-bytes N --records N
Expansion limits: --depth N --visits N --commands N --transforms N --payload-bytes N
Batch limits: --total-commands N --total-visits N --total-payload-bytes N
Geometry policy: --reject-zero-area --reject-stationary --extent N --max-contours N
Output options by command: --output-bytes N --root-limit N
Exit 0 on completion, 3 for reported differences or invalid glyphs, 2 for command or framing errors.
";

pub fn run(args: impl Iterator<Item = OsString>, output: &mut impl Write) -> Result<i32> {
    let mut all = args.peekable();
    let command = all.next().unwrap_or_else(|| OsString::from("help"));
    let command = command.to_str().ok_or_else(|| Fault::new(Code::Input, "command requires UTF-8"))?;
    let args = Arguments::parse(all)?;
    match command {
        "help" | "-h" | "--help" => {
            args.finish()?;
            print(output, format_args!("{USAGE}"))?;
            Ok(OK)
        }
        "pack" => pack(args, output),
        "recipe" => recipe(args, output),
        "canonical" | "canonicalize" | "normalize" => canonical_package(args, output),
        "index" => index(args, output),
        "layout" => layout(args, output),
        "record" => record(args, output),
        "deps" => deps(args, output),
        "impact" => impact_report(args, output),
        "expand" => expand_one(args, output),
        "audit" => audit_many(args, output),
        "preview" => preview(args, output),
        "sheet" => sheet(args, output),
        "sample" => sample_points(args, output),
        "slice" => slice(args, output),
        "assemble" => assemble_sources(args, output),
        "units" => convert_design_units(args, output),
        "compare" => compare_two(args, output, false),
        "canonical-compare" | "semantic-compare" => compare_two(args, output, true),
        _ => Err(Fault::new(Code::Input, format!("unknown command {command}"))),
    }
}

fn pack(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let input = args.path("recipe path")?;
    let target = args.path("output package")?;
    let strict = args.flag("strict");
    let canonical = canonical_flag(&mut args);
    let mut limits = EncodeLimits::default();
    limits.package_bytes = args.number("package-bytes", limits.package_bytes)?;
    limits.record_bytes = args.number("record-bytes", limits.record_bytes)?;
    limits.records = args.number("records", limits.records)?;
    let mut recipe_limits = RecipeLimits::default();
    recipe_limits.bytes = args.number("recipe-bytes", recipe_limits.bytes)?;
    let strict_limits = if strict { Some(args.audit_limits()?) } else { None };
    args.finish()?;

    let file = File::open(&input).map_err(|error| Fault::io("open recipe", error))?;
    let spec = read_recipe(file, recipe_limits)?;
    let spec = if canonical { canonicalize_spec(spec) } else { spec };
    let bytes = encode_package(&spec, limits)?;
    if let Some(audit_limits) = strict_limits {
        let open_limits = DecodeLimits {
            package_bytes: limits.package_bytes as u64,
            records: limits.records.min(u32::MAX as usize) as u32,
            record_bytes: limits.record_bytes,
            ..DecodeLimits::default()
        };
        let mut package = Package::open(Cursor::new(bytes.as_slice()), open_limits)?;
        let report = audit(&mut package, &Selection::All, audit_limits)?;
        if !report.all_usable() {
            report::audit(output, &report, false)?;
            return Ok(FINDINGS);
        }
    }
    let receipt = publish_file(&target, &bytes)?;
    report::published(output, "package", &receipt, spec.entries.len())?;
    Ok(OK)
}

fn recipe(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let target = args.path("output recipe")?;
    let read_limits = args.decode_limits()?;
    let selection = args.selection()?;
    let canonical = canonical_flag(&mut args);
    let output_bytes = args.number("output-bytes", 16 * 1024 * 1024)?;
    let selected = args.number("root-limit", 65_536)?;
    let total_bytes = args.number("total-payload-bytes", 32 * 1024 * 1024)?;
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let plan = plan_selection(package.index(), &selection, selected)?;
    let mut meter = PayloadMeter::new(total_bytes);
    let mut entries = Vec::with_capacity(plan.ids.len());
    for id in plan.ids {
        entries.push((id, package.load(id, &mut meter)?));
    }
    let spec = PackageSpec::new(package.index().header.units_per_em, entries);
    let spec = if canonical { canonicalize_spec(spec) } else { spec };
    let text = write_recipe(&spec, output_bytes)?;
    let receipt = publish_file(&target, text.as_bytes())?;
    report::published(output, "recipe", &receipt, spec.entries.len())?;
    Ok(OK)
}

/// Consume the canonical/semantic boolean aliases shared by publish and compare.
fn canonical_flag(args: &mut Arguments) -> bool {
    args.flag("canonical")
        || args.flag("semantic")
        || args.flag("canonicalize")
        || args.flag("normalize")
}

fn canonical_package(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let target = args.path("output package")?;
    let read_limits = args.decode_limits()?;
    let total_bytes = args.number("total-payload-bytes", 32 * 1024 * 1024)?;
    let mut encode = EncodeLimits::default();
    encode.package_bytes = args.number("package-bytes", encode.package_bytes)?;
    encode.record_bytes = args.number("record-bytes", encode.record_bytes)?;
    encode.records = args.number("records", encode.records)?;
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let ids = package.index().ids().collect::<Vec<_>>();
    let mut meter = PayloadMeter::new(total_bytes);
    let mut entries = Vec::with_capacity(ids.len());
    for id in ids {
        let glyph = package.load(id, &mut meter)?;
        entries.push((id, canonicalize_glyph(glyph)));
    }
    let spec = PackageSpec::new(package.index().header.units_per_em, entries);
    let bytes = encode_package(&spec, encode)?;
    let receipt = publish_file(&target, &bytes)?;
    report::published(output, "canonical", &receipt, spec.entries.len())?;
    Ok(OK)
}

fn index(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let read_limits = args.decode_limits()?;
    let selection = args.selection()?;
    let selected = args.number("root-limit", 65_536)?;
    args.finish()?;

    let package = Package::open_file(&source, read_limits)?;
    let plan = plan_selection(package.index(), &selection, selected)?;
    let header = package.index().header;
    print(output, format_args!(
        "header\tunits={}\trecords={}\tbytes={}\tdirectory_end={}\n",
        header.units_per_em, header.records, header.total_bytes, header.directory_end()
    ))?;
    let mut has_errors = false;
    for id in plan.ids {
        match package.entry(id) {
            Ok(entry) => {
                report::entry(output, entry)?;
                has_errors |= entry.fault().is_some();
            }
            Err(fault) => {
                print(output, format_args!("entry\t{id}\tabsent\t{fault}\n"))?;
                has_errors = true;
            }
        }
    }
    Ok(status(has_errors))
}

fn layout(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let read_limits = args.decode_limits()?;
    let defaults = LayoutLimits::default();
    let limits = LayoutLimits {
        intervals: args.number("intervals", defaults.intervals)?,
        owner_links: args.number("owner-links", defaults.owner_links)?,
    };
    args.finish()?;

    let package = Package::open_file(&source, read_limits)?;
    let layout = package.index().layout(limits)?;
    report::layout(output, &layout)?;
    Ok(status(layout.contested_bytes != 0))
}

fn record(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let id = args.id()?;
    let read_limits = args.decode_limits()?;
    let mut meter = PayloadMeter::new(args.number("payload-bytes", read_limits.record_bytes as u64)?);
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let glyph = package.load(id, &mut meter)?;
    report::glyph(output, id, &glyph)?;
    let receipt = meter.receipt();
    print(output, format_args!(
        "read\tbytes={}\treads={}\n", receipt.payload_bytes, receipt.payload_reads
    ))?;
    Ok(OK)
}

fn deps(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let read_limits = args.decode_limits()?;
    let roots = args.required_ids()?;
    let limits = args.dependency_limits()?;
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let graph = dependencies(&mut package, &roots, limits)?;
    let order = graph.order();
    report::dependency_graph(output, &graph, &order)?;
    Ok(status(!graph.faults.is_empty() || order.is_err()))
}

fn impact_report(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let id = args.id()?;
    let read_limits = args.decode_limits()?;
    let defaults = ImpactLimits::default();
    let limits = ImpactLimits {
        graph: args.dependency_limits()?,
        witnesses: args.number("witnesses", defaults.witnesses)?,
        witness_nodes: args.number("witness-nodes", defaults.witness_nodes)?,
    };
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let impact = impact(&mut package, id, limits)?;
    report::impact(output, &impact)?;
    Ok(status(!impact.complete() || !impact.target_present))
}

fn expand_one(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let id = args.id()?;
    let read_limits = args.decode_limits()?;
    let limits = args.resolve_limits()?;
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let outline = expand(&mut package, id, limits)?;
    report::expansion(output, &outline)?;
    Ok(OK)
}

fn audit_many(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let read_limits = args.decode_limits()?;
    let selection = args.selection()?;
    let limits = args.audit_limits()?;
    let details = args.flag("details");
    let causes = if args.flag("causes") {
        let defaults = CauseLimits::default();
        Some(CauseLimits {
            groups: args.number("cause-groups", defaults.groups)?,
            examples_per_group: args.number("cause-examples", defaults.examples_per_group)?,
        })
    } else {
        None
    };
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let audit = audit(&mut package, &selection, limits)?;
    let summary = causes.map(|limits| audit.causes(limits)).transpose()?;
    report::audit(output, &audit, details)?;
    if let Some(summary) = summary {
        report::causes(output, &summary)?;
    }
    Ok(status(!audit.all_usable()))
}

fn preview(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let id = args.id()?;
    let target = args.path("output SVG")?;
    let read_limits = args.decode_limits()?;
    let limits = args.resolve_limits()?;
    let defaults = GlyphOptions::default();
    let options = GlyphOptions {
        padding: args.number("padding", defaults.padding)?,
        max_bytes: args.number("output-bytes", defaults.max_bytes)?,
        fill: args.fill(),
        geometry: args.geometry()?,
    };
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let outline = expand(&mut package, id, limits)?;
    let preview = render_glyph(&outline, options)?;
    let receipt = publish_file(&target, preview.svg.as_bytes())?;
    report::published(output, "preview", &receipt, 1)?;
    Ok(OK)
}

fn sheet(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let target = args.path("output SVG")?;
    let read_limits = args.decode_limits()?;
    let selection = args.selection()?;
    let defaults = SheetOptions::default();
    let options = SheetOptions {
        columns: args.number("columns", defaults.columns)?,
        cell_size: args.number("cell", defaults.cell_size)?,
        gutter: args.number("gutter", defaults.gutter)?,
        inset: args.number("inset", defaults.inset)?,
        max_cells: args.number("root-limit", defaults.max_cells)?,
        max_bytes: args.number("output-bytes", defaults.max_bytes)?,
        total_commands: args.number("total-commands", defaults.total_commands)?,
        total_payload_bytes: args.number("total-payload-bytes", defaults.total_payload_bytes)?,
        total_visits: args.number("total-visits", defaults.total_visits)?,
        fill: args.fill(),
        resolve: args.resolve_limits()?,
        geometry: args.geometry()?,
    };
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let sheet = render_sheet(&mut package, &selection, options)?;
    let receipt = publish_file(&target, sheet.svg.as_bytes())?;
    report::sheet(output, &sheet)?;
    report::published(output, "sheet", &receipt, sheet.cells.len())?;
    Ok(status(sheet.cells.iter().any(|cell| cell.fault.is_some())))
}

fn slice(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let target = args.path("output package")?;
    let roots = args.required_ids()?;
    let read_limits = args.decode_limits()?;
    let graph = args.dependency_limits()?;
    let mut encode = EncodeLimits::default();
    encode.package_bytes = args.number("output-bytes", encode.package_bytes)?;
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let extracted = extract(&mut package, &roots, ExtractLimits { graph, encode })?;
    let receipt = publish_file(&target, &extracted.bytes)?;
    report::extraction(output, &extracted)?;
    report::published(output, "slice", &receipt, extracted.members.len())?;
    Ok(OK)
}

fn compare_two(mut args: Arguments, output: &mut impl Write, force_canonical: bool) -> Result<i32> {
    let left = args.path("left input package")?;
    let right = args.path("right input package")?;
    let read_limits = args.decode_limits()?;
    let ids = args.ids()?;
    let limits = comparison_limits(&mut args)?;
    let normalized = args.flag("normalized");
    let canonical = force_canonical || canonical_flag(&mut args);
    let mode = match (normalized, canonical) {
        (false, false) => GeometryMode::DesignCoordinates,
        (true, false) => GeometryMode::EmNormalized,
        (false, true) => GeometryMode::Canonical,
        (true, true) => GeometryMode::CanonicalEm,
    };
    args.finish()?;

    let mut left: FilePackage = Package::open_file(&left, read_limits)?;
    let mut right: FilePackage = Package::open_file(&right, read_limits)?;
    let comparison = compare(&mut left, &mut right, ids.as_deref(), mode, limits)?;
    report::comparison(output, &comparison)?;
    Ok(status(!comparison.equal()))
}

fn sample_points(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let id = args.id()?;
    let read_limits = args.decode_limits()?;
    let expand_limits = args.resolve_limits()?;
    let defaults = SamplingOptions::default();
    let limits = SampleLimits {
        max_samples: args.number("samples", defaults.limits.max_samples)?,
        max_vertices: args.number("vertices", defaults.limits.max_vertices)?,
        max_subdivisions: args.number("subdivisions", defaults.limits.max_subdivisions)?,
        max_depth: args.number("subdivision-depth", defaults.limits.max_depth)?,
        max_edge_tests: args.number("edge-tests", defaults.limits.max_edge_tests)?,
    };
    let locations = args.points(limits.max_samples)?;
    let options = SamplingOptions {
        tolerance_milli: args.number("tolerance-milli", defaults.tolerance_milli)?,
        even_odd: args.flag("even-odd"),
        limits,
    };
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let outline = expand(&mut package, id, expand_limits)?;
    let sampled = sample(&outline, &locations, options)?;
    report::sample(output, id, &sampled)?;
    Ok(OK)
}

fn assemble_sources(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let target = args.path("output package")?;
    let defaults = AssemblyLimits::default();
    let contributors = args.number("contributors", defaults.contributors)?;
    let paths = args.paths(contributors)?;
    let read_limits = args.decode_limits()?;
    let mut encode = defaults.encode;
    encode.package_bytes = args.number("output-bytes", encode.package_bytes)?;
    let limits = AssemblyLimits {
        contributors,
        definitions: args.number("definitions", defaults.definitions)?,
        source_bytes: args.number("source-bytes", defaults.source_bytes)?,
        encode,
        audit: args.audit_limits()?,
    };
    let duplicate_policy = if args.flag("reuse-identical") {
        DuplicatePolicy::ReuseIdentical
    } else {
        DuplicatePolicy::Reject
    };
    args.finish()?;

    let mut packages = Vec::with_capacity(paths.len());
    for path in paths {
        packages.push(Package::open_file(&path, read_limits)?);
    }
    let result = assemble(&mut packages, duplicate_policy, limits)?;
    let receipt = publish_file(&target, &result.bytes)?;
    report::assembly(output, &result)?;
    report::published(output, "assembly", &receipt, result.origins.len())?;
    Ok(OK)
}

fn convert_design_units(mut args: Arguments, output: &mut impl Write) -> Result<i32> {
    let source = args.path("input package")?;
    let units = args.target_units()?;
    let target = args.path("output package")?;
    let read_limits = args.decode_limits()?;
    let defaults = UnitLimits::default();
    let mut encode = defaults.encode;
    encode.package_bytes = args.number("output-bytes", encode.package_bytes)?;
    let limits = UnitLimits {
        input_bytes: args.number("source-bytes", defaults.input_bytes)?,
        encode,
        compare: comparison_limits(&mut args)?,
    };
    args.finish()?;

    let mut package = Package::open_file(&source, read_limits)?;
    let converted = convert_units(&mut package, units, limits)?;
    let receipt = publish_file(&target, &converted.bytes)?;
    report::conversion(output, &converted)?;
    report::published(output, "units", &receipt, converted.records)?;
    Ok(OK)
}

fn comparison_limits(args: &mut Arguments) -> Result<CompareLimits> {
    let defaults = CompareLimits::default();
    Ok(CompareLimits {
        roots: args.number("root-limit", defaults.roots)?,
        total_commands: args.number("total-commands", defaults.total_commands)?,
        total_bytes: args.number("total-payload-bytes", defaults.total_bytes)?,
        total_visits: args.number("total-visits", defaults.total_visits)?,
        per_side: args.resolve_limits()?,
    })
}

fn status(findings: bool) -> i32 {
    if findings { FINDINGS } else { OK }
}

fn print(output: &mut impl Write, args: std::fmt::Arguments<'_>) -> Result<()> {
    output.write_fmt(args).map_err(|error| Fault::io("write report", error))
}
