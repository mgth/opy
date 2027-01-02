// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The rules of `BITSTREAM.md` that bind a decoder, by section.

pub struct Rule {
    /// Section, then a name. Vectors refer to it.
    pub id: &'static str,
    pub text: &'static str,
    /// What the vectors do not show, or why there is none.
    pub gap: &'static str,
}

const fn rule(id: &'static str, text: &'static str) -> Rule {
    Rule { id, text, gap: "" }
}

const fn partly(id: &'static str, text: &'static str, gap: &'static str) -> Rule {
    Rule { id, text, gap }
}

pub const RULES: &[Rule] = &[
    rule("1.uv", "`uv`: at most nine bytes, leading zero groups allowed"),
    rule("1.str", "`str` is UTF-8"),
    rule("1.check", "`check` is verified in every block that is read, skipped ones included"),
    rule("1.fit", "what does not fit in what holds it is invalid"),
    rule("2.signature", "`OPY1`; another digit is another version"),
    rule("2.skip-even", "blocks of unknown even types are skipped anywhere after HEAD"),
    rule("2.refuse-odd", "blocks of unknown odd types are refused"),
    rule("2.place", "known types are refused out of place or once too often"),
    rule("2.reserved", "the reserved type 12 is skipped"),
    rule("2.block-checks", "the check of a block inside a unit starts from its `fields_check`"),
    rule("2.later-fields", "bytes after the known fields of a payload are ignored"),
    rule("3.version", "versions other than 1 are refused, 0 included"),
    rule("3.tools", "bit 0 of `tools`: prediction between elements; other bits are refused"),
    rule(
        "3.tools-first",
        "a decoder built without the tool refuses it before it reads on (INT-2d)",
    ),
    partly(
        "3.ranges",
        "ranges of the fields of HEAD",
        "the highest `total`, 2^40, in a whole file; two streams have a second defect, since no \
         unit can agree with a `unit_size` of 0 and no file holds more than 2^40 samples",
    ),
    rule("3.groups", "`coding_group` has no effect without prediction, but its range applies"),
    rule("3.total", "`total` = 0: the stream ends with the file, after one unit at least"),
    rule("3.largest-unit", "no UNIT is larger than a stated `largest_unit`, which may be too high"),
    rule("3.level", "`level` is 0 to 3; a HEAD that ends before it claims none"),
    rule("3.unit-checks", "both checks of a UNIT depend on H: HEAD but `total` and `largest_unit`"),
    partly(
        "4.sequence",
        "units follow each other, by `index` and by `start`, until N samples",
        "`start + count` above 2^40, which only what a container carries can reach",
    ),
    rule("4.fields", "`step_phase` is below 160; one AUDIO per element"),
    rule("4.lengths", "a unit holds 1 to U samples"),
    rule("4.order", "the decoding order changes from unit to unit; references come before"),
    partly(
        "4.alone",
        "a unit decodes without any other (TR-2)",
        "a use of every accepted file of several units, not a file of its own",
    ),
    partly(
        "4.skip-audio",
        "the audio of a coding group without any wanted element is not examined (INT-4)",
        "a use of the refused streams of section 5, decoded for element 0 alone: see the README. \
         Inside a group with a wanted element, skipping is allowed and not required",
    ),
    rule("5.element", "the element of an AUDIO block is below M"),
    rule("5.1-parts", "two parts, the first one after its length, which ends inside the block"),
    rule("5.1-end", "zero bytes past the end of the first part; bytes left over in it are ignored"),
    rule("5.1-code", "`code` may reach or exceed `range`"),
    partly(
        "5.2-models",
        "models of two averages, whose value is clamped",
        "the clamp never acts: the value stays between 71 and 65464",
    ),
    rule("5.2-number", "adaptive integers of every length"),
    rule("5.3-pieces", "pieces cut at F, F + 160...; one piece if K <= F"),
    rule("5.3-steps", "steps from -1 to 23; higher ones are invalid"),
    rule("5.4-blocks", "coefficients are read for blocks with a coded sample, else kept"),
    rule("5.4-own", "every number of own coefficients, in four classes"),
    rule("5.4-cross", "references used or not, weight 0 included"),
    rule("5.5-mix", "mix of the references, rounded and clamped"),
    rule("5.5-prediction", "`d` uses the weights of the current block for earlier samples"),
    rule("5.5-clamps", "clamps of `q1` and of the prediction"),
    rule("5.5-stages", "filters in cascade, which learn during silence too"),
    partly(
        "5.6-filter",
        "output and learning of a filter",
        "the wraps to 32 and 64 bits, and `sh` of 1 or less: no stream that reaches them is known",
    ),
    rule("5.7-step", "residuals over a step"),
    rule("5.7-law", "the law of each piece with a step: 100 scales, others are invalid; 3 shapes"),
    rule("5.7-tables", "every symbol of every table that has a frequency"),
    rule("5.7-end", "states and words from the start, plain bits from the end, zero past both"),
    rule("5.7-escape", "values behind an escape, of 0 to 26 bits; more are invalid"),
    rule("5.7-range", "samples of 24 bits; others are invalid"),
    rule("5.8-values", "a value for each element, in index order; DIGEST needs no PROGRAMME"),
    rule("5.8-method", "a DIGEST of another method is ignored"),
    partly(
        "5.8-compare",
        "a decoder that verifies compares the elements that it decodes, and refuses a unit whose \
         samples are others",
        "that its error is not that of damaged data; a decoder that does not verify gives the \
         refused stream to its end",
    ),
    rule("6.required", "a file with MOTION, SOURCE or GAINS needs a PROGRAMME, even for its samples"),
    rule("6.fields", "fields of PROGRAMME; half a frame rate is invalid"),
    rule("6.lengths", "fields added to a structure are skipped by its length"),
    rule("6.1-system", "room or polar coordinates; others are invalid"),
    rule("6.1-denominators", "denominators from 1 to 2^24"),
    rule("6.1-bounds", "a code divided by its denominator is, in absolute value, below 2 for a coordinate or a size, and below 128 for a gain in dB"),
    rule("6.2-kinds", "kinds of element"),
    rule("6.2-grid", "every element has its grid"),
    rule("6.2-pose", "pose of a channel"),
    rule("6.2-labels", "labels that are not listed are read as 255"),
    rule("6.2-ambisonic", "component numbers and normalisations"),
    rule("6.3-language", "a language is given as written, even if it is no BCP 47 tag"),
    rule("6.3-groups", "groups and their gains"),
    rule("6.3-presentations", "presentations and their measurements"),
    rule("6.3-source-level", "the level stated by the source is given"),
    rule("6.3-gains", "gain sequences; an unknown strength is read as 0, an entry of another scope ignored"),
    rule("6.3-level", "`level` is 0 to 3; a presentation that ends before it claims none"),
    rule("6.3-members", "element indices are below M, each at most once"),
    rule("6.3-unknown", "unknown roles are read as 0, unknown measurements ignored"),
    rule("6.4-sources", "sources, their flags, and the element of each of their channels"),
    rule("6.4-members", "element indices are below M; one may come again, or be in no source"),
    rule("7.records", "at most one record per element, for an element that exists"),
    rule("7.absent", "without a record, an element has its default values"),
    rule("7.time", "events fall on samples of the unit"),
    rule("7.state", "the state holds before the first sample, and is not an event"),
    rule("7.1-ramp", "a new target starts a ramp from the value reached"),
    rule("7.1-untouched", "a property absent from an event goes on"),
    rule("7.1-same-sample", "events on the same sample apply in order"),
    rule("7.1-empty", "events without any value"),
    rule("7.1-longest", "ramps of at most 2^28 samples, even where nothing ramps"),
    rule("7.1-gain", "codes of a gain; 0 is silence"),
    rule("7.1-scalars", "properties that do not ramp change at the sample of the event"),
    rule("7.1-flags", "flags are 0 or 1"),
    rule("7.1-defaults", "default values, distance 1.0 in a polar grid"),
    rule("7.1-unknown", "values for unknown bits are skipped"),
    rule("7.2-ramping", "ramps under way, only of what is stated and ramps"),
    rule("7.2-elapsed", "elapsed below total, total from 1 to 2^28"),
    rule("7.2-default", "a property may be stated at its default value"),
    rule("7.2-silence", "a ramp from silence takes the level of its target"),
    rule("7.2-unknown", "unknown properties of a state are skipped, ramping or not"),
    rule("7.3-fixed", "codes in fixed point, rounded"),
    rule("7.3-bounds", "fixed-point values are below 2^31 in absolute value"),
    rule("7.3-law", "values during a ramp"),
    rule("7.3-azimuth", "an azimuth is reduced once at rest, and when a ramp starts from it"),
    rule("7.3-gain", "level and fade ramp together"),
    rule("7.3-silence", "silence at rest has level 0"),
    rule("8.fields", "element of a curve"),
    rule("8.place", "a curve replaces the base ramps from `begin` to its end, excluded"),
    rule("8.base-under", "an event starts from the base value, not from that of the curve"),
    rule("8.begin", "a curve goes on from unit to unit"),
    rule("8.touching", "a curve touches the unit that holds it"),
    rule("8.duration", "curves of 1 to 2^28 samples"),
    rule("8.order", "curves in order and without overlap, known or not"),
    rule("8.path", "straight lines and Bezier curves; P0 at the first sample"),
    rule("8.progress", "the five kinds of progress"),
    rule("8.azimuth", "the azimuth is reduced in the result only"),
    rule("8.gain", "a gain curve moves the level and leaves the fade"),
    rule("8.unknown", "curves of an unknown property, path or progress are ignored"),
    rule("9.fields", "tag, delay below K, bytes"),
    rule("9.source", "a source of the programme"),
    rule("9.place", "several blocks, in the file and in units; delay 0 in the file"),
    rule("9a.fields", "records in increasing order of their sequence, 16 at most"),
    rule("9a.values", "the three measures, `per` from 1 to 1000000, gains from 0 to 256"),
    rule("9a.ramps", "the gain during a ramp, from an event or from the state; ramps of at most 2^28 samples"),
    rule("9a.absent", "without a record, or without GAINS, the gain is 1"),
    rule("9a.time", "events fall on samples of the unit, at least 32 samples apart in it"),
    partly(
        "10.header",
        "what HEAD claims is within its level",
        "M x U at levels 1 and 2, where it cannot be exceeded alone; the highest level that a \
         decoder accepts, which is its own choice",
    ),
    partly(
        "10.none",
        "a stream without a level is refused, unless the decoder has read all of it through \
         and found it within its limits, or its user asked to try and is told that it may stop on \
         the way",
        "that it is refused by default: every stream here without a level is one that a decoder \
         must decode once it is asked to try",
    ),
    rule("10.group", "elements of a coding group, only with prediction between elements"),
    rule("10.references", "references of an element in a block"),
    partly(
        "10.units",
        "units that begin in any second, which starts anywhere",
        "a UNIT block that is too large: its file would take 3 MB",
    ),
    partly(
        "10.events",
        "events of an element in a unit",
        "a burst across two units, which a decoder need not look for",
    ),
    partly("10.curves", "curves of a property that begin in a unit", "the same"),
    partly(
        "10.configuration",
        "bytes of PROGRAMME and of the SOURCE blocks before the first UNIT",
        "the bounds of levels 2, the same, and 3: its file would take 1 MB",
    ),
    partly(
        "10.presentations",
        "the level of a presentation counts the elements that it needs, those of their coding \
         groups included, and the stream whole; that of HEAD need not suit",
        "U, M x U, taps, and a UNIT block that is too large: they are counted as for the stream. \
         After damage, units missing for which the level of the presentation has no room, and data \
         beyond that level in a damaged unit: tests of the decoder show both",
    ),
    partly(
        "11.defects",
        "a defect under right checks stops a player too",
        "a use of the refused streams, not files of their own: see the README",
    ),
    rule("11.time", "what is lost lasts as long as it did"),
    rule("11.count", "missing units hold 1 to U samples each, and the level has room for them; another `index` is a defect"),
    rule("11.length", "the length of a damaged block is believed if a right one follows; if not, the rest of the unit is lost"),
    rule("11.kind", "the type and the element of a damaged block are not used"),
    rule("11.unseen", "damage that no inner check sees: the whole unit is lost"),
    rule("11.other-unit", "a block of another unit is a damaged one: its check is wrong"),
    rule("11.order", "so it is if the damaged blocks do not explain which good ones are there, or their order"),
    rule("11.invalid", "invalid data under a right check, or more than the level allows, in a unit whose check is wrong, is lost; so are the elements of its group that come later"),
    rule("11.extent", "a damaged unit goes up to the next good one, over damaged ones"),
    rule("11.element", "without its AUDIO, an element is silent, and only that element"),
    rule("11.group", "with prediction, so is its whole coding group"),
    rule("11.motion", "without its MOTION, a unit goes on from the one before, without curves"),
    rule("11.motion-unknown", "but only for one unit, and not from the start: silence then"),
    rule("11.curves", "without CURVES, the base ramps"),
    rule("11.source", "source data has no effect"),
    rule("11.gains", "in a unit damaged anywhere, GAINS is not read: the ramp of a gain goes on, then holds"),
    rule("11.digest", "without its DIGEST, or with an invalid one, a unit loses nothing"),
    rule("11.contradicted", "a sound that a right DIGEST contradicts is lost, as invalid data is"),
    rule("11.fields", "with a wrong `fields_check`, the whole unit is lost"),
    partly(
        "11.programme",
        "without PROGRAMME, nothing plays",
        "a damaged HEAD: every decoder refuses the file, see 1.check",
    ),
    rule("11.no-programme", "a stream that has no PROGRAMME loses no motion"),
    rule("11.next", "the next good unit restores everything"),
    rule("11.search", "the next unit is looked for where a length is not to be believed"),
    partly(
        "11.open-end",
        "at the end of a stream without `total`, the sound ends",
        "that the player says that more may be missing",
    ),
    partly(
        "12.join",
        "after a join, the state written in the unit holds; curves are cut",
        "a join between streams of several levels or bytes of HEAD: that is the work of the \
         program that joins",
    ),
];

/// Rules that no stream can show.
pub const NOT_FOR_DECODERS: &str = "\
Rules that bind encoders alone have no vector: a decoder need not check them, and, but for the \
languages, the text does not say what it gives when they are broken. They are the elements of a \
coding group in the same presentations (4, INT-4; `presentation-level-alone`, \
`presentation-needed-elements`, `presentation-group` and `presentation-references` break this on \
purpose, since a presentation needs elements that it does not play only then), languages that \
are BCP 47 tags (6.3; a decoder gives any other text as it is, see 6.3-language), events that \
may be left out (7.1), a state equal to what the unit before leaves and a record for every \
element not at its default values (7.2), the base ramps at the ends of a curve, a full fade \
under a gain curve, and `deviation` (8).

That an encoder writes no bytes and no blocks kept for later editions (2) binds it alone too: a \
decoder ignores them, and some vectors have them on purpose.

That the first presentation is the default one, and that every element plays without any (6.3), \
binds players, whose output is not part of this suite.
";
