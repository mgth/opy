# Rules and their vectors

Written by `conformance/`: do not edit. Each rule of [BITSTREAM.md](../../BITSTREAM.md) that binds a decoder, by section, with the streams that show it. *Not shown* says what no stream of this suite shows. For section 11, the streams are those of `damaged/`.

| Rule | | Accepted | Refused | Not shown |
|---|---|---|---|---|
| 1.uv | `uv`: at most nine bytes, leading zero groups allowed | long-integers | integer-of-ten-bytes |  |
| 1.str | `str` is UTF-8 |  | programme-text, source-tag |  |
| 1.check | `check` is verified in every block that is read, skipped ones included |  | damaged-head, damaged-tools, damaged-unit, damaged-skipped-block, damaged-audio, damaged-programme, damaged-motion, damaged-curves, damaged-source, damaged-skipped-inside |  |
| 1.fit | what does not fit in what holds it is invalid |  | cut-check, block-too-long, head-cut, programme-cut, programme-structure-too-short, programme-source-channels, motion-record-missing, motion-event-too-short, curves-too-short, curves-missing, source-empty, gains-missing, gains-event-missing |  |
| 2.signature | `OPY1`; another digit is another version |  | signature, signature-later, draft |  |
| 2.skip-even | blocks of unknown even types are skipped anywhere after HEAD | skipped-blocks |  |  |
| 2.refuse-odd | blocks of unknown odd types are refused |  | unknown-odd-before-units, unknown-odd-between-units, unknown-odd-in-unit |  |
| 2.place | known types are refused out of place or once too often |  | block-before-head, no-head, second-head, second-programme, programme-after-unit, motion-in-file, source-after-unit, audio-in-file, curves-in-file, head-in-unit, programme-in-unit, unit-in-unit, second-motion, second-curves, second-digest, digest-before-audio, digest-in-file, second-gains, gains-before-audio, gains-in-file, curves-before-motion, motion-before-audio, source-before-audio, element-twice |  |
| 2.reserved | the reserved type 12 is skipped | skipped-blocks |  |  |
| 2.block-checks | the check of a block inside a unit starts from its `fields_check` |  | block-check-without-unit |  |
| 2.later-fields | bytes after the known fields of a payload are ignored | later-fields, later-metadata-fields, digest, gains |  |  |
| 3.version | versions other than 1 are refused, 0 included |  | head-version-0, head-version-2 |  |
| 3.tools | bit 0 of `tools`: prediction between elements; other bits are refused | cross, cross-filters, references | head-tools-2, head-tools-1099511627776 |  |
| 3.tools-first | a decoder built without the tool refuses it before it reads on (INT-2d) |  | head-tools-only |  |
| 3.ranges | ranges of the fields of HEAD | header-lowest, header-highest | head-sample-rate-7999, head-sample-rate-192001, head-bit-depth-23, head-bit-depth-25, head-unit-size-0, head-unit-size-960001, head-block-size-63, head-block-size-65537, head-step-size-0, head-step-size-128, head-total-1099511627777, head-elements-0, head-elements-256, head-stages-5, head-taps-0, head-taps-1025, head-rate-0, head-rate-65536 | the highest `total`, 2^40, in a whole file; two streams have a second defect, since no unit can agree with a `unit_size` of 0 and no file holds more than 2^40 samples |
| 3.groups | `coding_group` has no effect without prediction, but its range applies | header-highest, decoding-orders | head-coding-group-2 |  |
| 3.total | `total` = 0: the stream ends with the file, after one unit at least | total-not-stated | no-unit |  |
| 3.largest-unit | no UNIT is larger than a stated `largest_unit`, which may be too high | plain, header-highest, total-not-stated, level-1, level-2, level-3 | unit-above-largest |  |
| 3.level | `level` is 0 to 3; a HEAD that ends before it claims none | plain, join, level-1, level-2, level-3 | head-level-4 |  |
| 3.unit-checks | both checks of a UNIT depend on H: HEAD but `total` and `largest_unit` | later-fields, long-integers | unit-of-another-stream, check-without-head, fields-check-without-head |  |
| 4.sequence | units follow each other, by `index` and by `start`, until N samples | unit-lengths | unit-repeated, index-from-1, index-skipped, start-from-1, hole, overlap, unit-after-end, beyond-end, file-ends-early, last-unit-short | `start + count` above 2^40, which only what a container carries can reach |
| 4.fields | `step_phase` is below 160; one AUDIO per element | decoding-orders | step-phase, element-missing |  |
| 4.lengths | a unit holds 1 to U samples | plain, decoding-orders, unit-lengths, join | count-0, count-above-size |  |
| 4.order | the decoding order changes from unit to unit; references come before | decoding-orders, references |  |  |
| 4.alone | a unit decodes without any other (TR-2) | unit-lengths |  | a use of every accepted file of several units, not a file of its own |
| 4.skip-audio | the audio of a coding group without any wanted element is not examined (INT-4) |  |  | a use of the refused streams of section 5, decoded for element 0 alone: see the README. Inside a group with a wanted element, skipping is allowed and not required |
| 5.element | the element of an AUDIO block is below M |  | audio-element |  |
| 5.1-parts | two parts, the first one after its length, which ends inside the block | no-second-part | first-part-too-long |  |
| 5.1-end | zero bytes past the end of the first part; bytes left over in it are ignored | later-fields, silence, random-data, random-data-references |  |  |
| 5.1-code | `code` may reach or exceed `range` | code-above-range, raw-limit |  |  |
| 5.2-models | models of two averages, whose value is clamped | residuals |  | the clamp never acts: the value stays between 71 and 65464 |
| 5.2-number | adaptive integers of every length | own-prediction, own-sizes, reference-sizes |  |  |
| 5.3-pieces | pieces cut at F, F + 160...; one piece if K <= F | decoding-orders, step-phases, unit-lengths, steps |  |  |
| 5.3-steps | steps from -1 to 23; higher ones are invalid | plain, steps, steps-quiet, references-pauses | step-above-23 |  |
| 5.4-blocks | coefficients are read for blocks with a coded sample, else kept | own-prediction |  |  |
| 5.4-own | every number of own coefficients, in four classes | own-prediction, own-sizes |  |  |
| 5.4-cross | references used or not, weight 0 included | cross, cross-filters, references, reference-sizes, references-pauses |  |  |
| 5.5-mix | mix of the references, rounded and clamped | cross, cross-filters, references, reference-sizes, references-pauses, random-data-references |  |  |
| 5.5-prediction | `d` uses the weights of the current block for earlier samples | own-prediction, references, references-pauses |  |  |
| 5.5-clamps | clamps of `q1` and of the prediction | own-prediction, references, own-sizes, reference-sizes |  |  |
| 5.5-stages | filters in cascade, which learn during silence too | filters, filter-short, filters-usual, filters-four |  |  |
| 5.6-filter | output and learning of a filter | filters, cross-filters, header-highest, filter-short, filters-usual, filters-four |  | the wraps to 32 and 64 bits, and `sh` of 1 or less: no stream that reaches them is known |
| 5.7-step | residuals over a step | steps, steps-quiet |  |  |
| 5.7-law | the law of each piece with a step: 100 scales, others are invalid; 3 shapes | plain, residuals, laws | scale-below-0, scale-above-99 |  |
| 5.7-tables | every symbol of every table that has a frequency | laws |  |  |
| 5.7-end | states and words from the start, plain bits from the end, zero past both | no-second-part |  |  |
| 5.7-escape | values behind an escape, of 0 to 26 bits; more are invalid | residuals, laws, escapes-longest | escape-too-long |  |
| 5.7-range | samples of 24 bits; others are invalid | residuals | sample-too-high, sample-too-low, sample-far-too-high |  |
| 5.8-values | a value for each element, in index order; DIGEST needs no PROGRAMME | digest, digest-alone | digest-short |  |
| 5.8-method | a DIGEST of another method is ignored | digest |  |  |
| 5.8-compare | a decoder that verifies compares the elements that it decodes, and refuses a unit whose samples are others | digest, digest-alone | digest-wrong | that its error is not that of damaged data; a decoder that does not verify gives the refused stream to its end |
| 6.required | a file with MOTION, SOURCE or GAINS needs a PROGRAMME, even for its samples |  | motion-without-programme, source-without-programme, gains-without-programme, source-in-file-without-programme |  |
| 6.fields | fields of PROGRAMME; half a frame rate is invalid | programme-full, programme-unknown | programme-rate-numerator, programme-rate-denominator |  |
| 6.lengths | fields added to a structure are skipped by its length | programme-full, later-metadata-fields, gains |  |  |
| 6.1-system | room or polar coordinates; others are invalid | motion-azimuth | programme-system |  |
| 6.1-denominators | denominators from 1 to 2^24 | motion-rounding | programme-denominator-x-0, programme-denominator-z-high, programme-denominator-size-0, programme-denominator-gain-high, programme-denominator-scalar-0 |  |
| 6.1-bounds | a code divided by its denominator is, in absolute value, below 2 for a coordinate or a size, and below 128 for a gain in dB | motion-rounding | motion-position-high, motion-position-low, motion-size, motion-size-huge, motion-gain-high, motion-gain-low, motion-state-target-position, motion-state-target-size, motion-state-target-gain, motion-state-target-gain-low |  |
| 6.2-kinds | kinds of element | programme-full | programme-kind |  |
| 6.2-grid | every element has its grid | motion-random-1, motion-random-2, motion-random-3 | programme-grid |  |
| 6.2-pose | pose of a channel | programme-full | programme-has-pose |  |
| 6.2-labels | labels that are not listed are read as 255 | programme-unknown |  |  |
| 6.2-ambisonic | component numbers and normalisations | programme-full | programme-component-low, programme-component-high, programme-order-huge, programme-norm |  |
| 6.3-language | a language is given as written, even if it is no BCP 47 tag | programme-full |  |  |
| 6.3-groups | groups and their gains | programme-full | programme-group-gains |  |
| 6.3-presentations | presentations and their measurements | programme-full, programme-source-level, presentation-levels |  |  |
| 6.3-source-level | the level stated by the source is given | programme-source-level |  |  |
| 6.3-gains | gain sequences; an unknown strength is read as 0, an entry of another scope ignored | gains, gains-unknown |  |  |
| 6.3-level | `level` is 0 to 3; a presentation that ends before it claims none | programme-full, programme-unknown | programme-presentation-level |  |
| 6.3-members | element indices are below M, each at most once |  | programme-group-element, programme-group-element-twice, programme-presentation-element, programme-presentation-element-twice |  |
| 6.3-unknown | unknown roles are read as 0, unknown measurements ignored | programme-unknown |  |  |
| 6.4-sources | sources, their flags, and the element of each of their channels | programme-full, programme-unknown |  |  |
| 6.4-members | element indices are below M; one may come again, or be in no source | programme-full | programme-source-element |  |
| 7.records | at most one record per element, for an element that exists |  | motion-element-twice, motion-element |  |
| 7.absent | without a record, an element has its default values | motion-scalars, join |  |  |
| 7.time | events fall on samples of the unit |  | motion-event-after-unit, motion-event-far, motion-second-event-after-unit |  |
| 7.state | the state holds before the first sample, and is not an event | motion-ramps, motion-random-1, motion-random-2, motion-random-3, join |  |  |
| 7.1-ramp | a new target starts a ramp from the value reached | motion-ramps, motion-random-1, motion-random-2, motion-random-3 |  |  |
| 7.1-untouched | a property absent from an event goes on | motion-ramps |  |  |
| 7.1-same-sample | events on the same sample apply in order | motion-ramps, motion-random-1, motion-random-2, motion-random-3 |  |  |
| 7.1-empty | events without any value | motion-ramps |  |  |
| 7.1-longest | ramps of at most 2^28 samples, even where nothing ramps | motion-long-ramp | motion-ramp, motion-ramp-of-nothing |  |
| 7.1-gain | codes of a gain; 0 is silence | motion-gain |  |  |
| 7.1-scalars | properties that do not ramp change at the sample of the event | motion-scalars |  |  |
| 7.1-flags | flags are 0 or 1 |  | motion-active, motion-snap, motion-no-trim, motion-state-active, motion-state-snap, motion-state-no-trim |  |
| 7.1-defaults | default values, distance 1.0 in a polar grid | motion-azimuth, motion-scalars |  |  |
| 7.1-unknown | values for unknown bits are skipped | unknown-properties |  |  |
| 7.2-ramping | ramps under way, only of what is stated and ramps | motion-gain, motion-long-ramp | motion-ramping-not-stated, motion-ramping-active, motion-ramping-no-trim, motion-state-fade |  |
| 7.2-elapsed | elapsed below total, total from 1 to 2^28 | motion-long-ramp | motion-elapsed, motion-elapsed-of-nothing, motion-state-ramp |  |
| 7.2-default | a property may be stated at its default value | unknown-properties |  |  |
| 7.2-silence | a ramp from silence takes the level of its target | motion-gain, unknown-properties |  |  |
| 7.2-unknown | unknown properties of a state are skipped, ramping or not | unknown-properties |  |  |
| 7.3-fixed | codes in fixed point, rounded | motion-rounding |  |  |
| 7.3-bounds | fixed-point values are below 2^31 in absolute value |  | motion-state-level, motion-state-level-low, motion-state-position, motion-state-size, curves-point-high, curves-point-low |  |
| 7.3-law | values during a ramp | motion-ramps, motion-rounding, motion-long-ramp, motion-random-1, motion-random-2, motion-random-3 |  |  |
| 7.3-azimuth | an azimuth is reduced once at rest, and when a ramp starts from it | motion-azimuth |  |  |
| 7.3-gain | level and fade ramp together | motion-gain, motion-random-1, motion-random-2, motion-random-3 |  |  |
| 7.3-silence | silence at rest has level 0 | motion-gain |  |  |
| 8.fields | element of a curve |  | curves-element |  |
| 8.place | a curve replaces the base ramps from `begin` to its end, excluded | curves-paths, curves-properties, curves-over-ramps, curves-edges |  |  |
| 8.base-under | an event starts from the base value, not from that of the curve | curves-over-ramps |  |  |
| 8.begin | a curve goes on from unit to unit | curves-paths, curves-over-ramps, curves-longest, join |  |  |
| 8.touching | a curve touches the unit that holds it | curves-paths, curves-edges | curves-far-before, curves-after-unit, curves-before-unit, curves-before-unit-unknown |  |
| 8.duration | curves of 1 to 2^28 samples | curves-edges, curves-longest | curves-duration-0, curves-duration |  |
| 8.order | curves in order and without overlap, known or not | curves-properties | curves-overlap, curves-overlap-unknown, curves-time-order, curves-property-order, curves-element-order, curves-overlap-unknown-path, curves-overlap-unknown-progress |  |
| 8.path | straight lines and Bezier curves; P0 at the first sample | curves-paths |  |  |
| 8.progress | the five kinds of progress | curves-paths |  |  |
| 8.azimuth | the azimuth is reduced in the result only | curves-properties |  |  |
| 8.gain | a gain curve moves the level and leaves the fade | curves-properties |  |  |
| 8.unknown | curves of an unknown property, path or progress are ignored | unknown-properties |  |  |
| 9.fields | tag, delay below K, bytes | source-data | source-delay |  |
| 9.source | a source of the programme | source-data | source-index, source-index-in-file |  |
| 9.place | several blocks, in the file and in units; delay 0 in the file | source-data | source-delay-in-file |  |
| 9a.fields | records in increasing order of their sequence, 16 at most | gains | gains-records, gains-twice, gains-order |  |
| 9a.values | the three measures, `per` from 1 to 1000000, gains from 0 to 256 | gains | gains-measure-0, gains-measure, gains-per-0, gains-per-high, gains-octaves-high, gains-decibels-high, gains-factor-high, gains-factor-low, gains-from-high |  |
| 9a.ramps | the gain during a ramp, from an event or from the state; ramps of at most 2^28 samples | gains | gains-elapsed, gains-ramp, gains-event-ramp |  |
| 9a.absent | without a record, or without GAINS, the gain is 1 | gains, gains-unknown |  |  |
| 9a.time | events fall on samples of the unit, at least 32 samples apart in it |  | gains-event-after-unit, gains-event-far, gains-events-close |  |
| 10.header | what HEAD claims is within its level | level-1, level-2, level-3 | level-1-elements, level-1-sample-rate, level-1-unit-size, level-1-taps, level-1-unit-bytes, level-2-elements, level-2-sample-rate, level-2-unit-size, level-2-taps, level-2-unit-bytes, level-3-elements, level-3-unit-samples, level-3-unit-size, level-3-taps, level-3-unit-bytes | M x U at levels 1 and 2, where it cannot be exceeded alone; the highest level that a decoder accepts, which is its own choice |
| 10.none | a stream without a level is refused, unless the decoder has read all of it through and found it within its limits, or its user asked to try and is told that it may stop on the way |  |  | that it is refused by default: every stream here without a level is one that a decoder must decode once it is asked to try |
| 10.group | elements of a coding group, only with prediction between elements | level-1-references, level-2-references, level-3-references, presentation-level-alone | level-1-group, level-2-group, level-3-group |  |
| 10.references | references of an element in a block | level-1-references, level-2-references, level-3-references | level-1-references, level-2-references, level-3-references |  |
| 10.units | units that begin in any second, which starts anywhere | level-1-units, level-2-units, level-3-units | level-1-units, level-2-units, level-3-units | a UNIT block that is too large: its file would take 3 MB |
| 10.events | events of an element in a unit | level-1-motion, level-2-motion, level-3-motion | level-1-events, level-2-events, level-3-events | a burst across two units, which a decoder need not look for |
| 10.curves | curves of a property that begin in a unit | level-1-motion, level-2-motion, level-3-motion, level-1-first-curves | level-1-curves, level-1-first-curves, level-2-curves, level-2-first-curves, level-3-curves, level-3-first-curves | the same |
| 10.configuration | bytes of PROGRAMME and of the SOURCE blocks before the first UNIT | level-1-configuration | level-1-configuration | the bounds of levels 2, the same, and 3: its file would take 1 MB |
| 10.presentations | the level of a presentation counts the elements that it needs, those of their coding groups included, and the stream whole; that of HEAD need not suit | presentation-levels, presentation-level-alone | presentation-elements, presentation-needed-elements, presentation-group, presentation-sample-rate, presentation-unit-bytes, presentation-configuration, presentation-units, presentation-events, presentation-curves, presentation-references | U, M x U, taps, and a UNIT block that is too large: they are counted as for the stream. After damage, units missing for which the level of the presentation has no room, and data beyond that level in a damaged unit: tests of the decoder show both |
| 11.defects | a defect under right checks stops a player too |  |  | a use of the refused streams, not files of their own: see the README |
| 11.time | what is lost lasts as long as it did | sound-damaged, fields-damaged, unit-missing, file-cut |  |  |
| 11.count | missing units hold 1 to U samples each, and the level has room for them; another `index` is a defect | impossible-index, level-1-hole, level-1-cut | hole-too-long, level-1-hole, level-1-cut |  |
| 11.length | the length of a damaged block is believed if a right one follows; if not, the rest of the unit is lost | neighbour-sounds-damaged, length-damaged, last-length-damaged, byte-added-before-sound, file-cut, sounds-alone-damaged, still-length-damaged |  |  |
| 11.kind | the type and the element of a damaged block are not used | element-damaged, type-damaged |  |  |
| 11.unseen | damage that no inner check sees: the whole unit is lost | place-unknown, element-given-twice, element-given-twice-damaged, unit-length-inside, unit-type-damaged, neighbours-damaged-unseen, place-unknown-before-skipped, unit-length-damaged, source-damaged-unseen |  |  |
| 11.other-unit | a block of another unit is a damaged one: its check is wrong | sounds-exchanged, sound-of-another-unit, motion-of-another-unit, curves-of-another-unit, source-of-another-unit, sound-of-another-stream, units-merged |  |  |
| 11.order | so it is if the damaged blocks do not explain which good ones are there, or their order | sound-gone-unexplained, sound-gone-before-motion, motion-gone, sound-after-motion, element-unknown, motion-given-twice, curves-given-twice, description-inside, unknown-odd-inside, motion-after-curves, digest-twice, sound-gone-before-digest, sound-after-digest, gains-twice |  |  |
| 11.invalid | invalid data under a right check, or more than the level allows, in a unit whose check is wrong, is lost; so are the elements of its group that come later | sound-invalid, motion-invalid, curves-invalid, reference-invalid, reference-invalid-last, events-beyond-the-level, curves-beyond-the-level, references-beyond-the-level, reference-contradicted |  |  |
| 11.extent | a damaged unit goes up to the next good one, over damaged ones | neighbours-damaged, neighbours-damaged-unseen, unit-holds-another |  |  |
| 11.element | without its AUDIO, an element is silent, and only that element | sound-damaged, type-damaged, two-sounds-damaged, sound-gone, last-unit-damaged |  |  |
| 11.group | with prediction, so is its whole coding group | reference-damaged, reference-gone, reference-invalid, reference-invalid-last, reference-damaged-later, references-damaged, references-beyond-the-level |  |  |
| 11.motion | without its MOTION, a unit goes on from the one before, without curves | neighbour-sounds-damaged, length-damaged, last-length-damaged, motion-damaged, sound-gone, file-cut, still-sound-damaged-later |  |  |
| 11.motion-unknown | but only for one unit, and not from the start: silence then | motion-damaged-twice, motion-damaged-first, motion-after-lost-unit, still-sounds-damaged, still-length-damaged |  |  |
| 11.curves | without CURVES, the base ramps | curves-damaged |  |  |
| 11.source | source data has no effect | source-damaged |  |  |
| 11.gains | in a unit damaged anywhere, GAINS is not read: the ramp of a gain goes on, then holds | gains-damaged, gains-beside-damage, gains-twice |  |  |
| 11.digest | without its DIGEST, or with an invalid one, a unit loses nothing | digest-damaged, digest-invalid |  |  |
| 11.contradicted | a sound that a right DIGEST contradicts is lost, as invalid data is | digest-contradicts, reference-contradicted |  |  |
| 11.fields | with a wrong `fields_check`, the whole unit is lost | motion-after-lost-unit, fields-damaged |  |  |
| 11.programme | without PROGRAMME, nothing plays | description-damaged, byte-added-before-description, bytes-added-before-description, byte-added-sounds-alone |  | a damaged HEAD: every decoder refuses the file, see 1.check |
| 11.no-programme | a stream that has no PROGRAMME loses no motion | byte-added-sounds-alone, sounds-alone-damaged |  |  |
| 11.next | the next good unit restores everything | sound-damaged, motion-damaged |  |  |
| 11.search | the next unit is looked for where a length is not to be believed | bytes-added, byte-added, two-bytes-added, false-start, old-unit, impossible-index, unit-beyond-the-end, unit-length-inside, unit-type-damaged, search-past-damaged, unit-holds-another, unit-length-damaged, skipped-damaged-first, byte-added-before-description, bytes-added-before-description, last-unit-damaged, byte-added-sounds-alone |  |  |
| 11.open-end | at the end of a stream without `total`, the sound ends | file-cut-open, no-unit-open |  | that the player says that more may be missing |
| 12.join | after a join, the state written in the unit holds; curves are cut | join |  | a join between streams of several levels or bytes of HEAD: that is the work of the program that joins |

Rules that bind encoders alone have no vector: a decoder need not check them, and, but for the languages, the text does not say what it gives when they are broken. They are the elements of a coding group in the same presentations (4, INT-4; `presentation-level-alone`, `presentation-needed-elements`, `presentation-group` and `presentation-references` break this on purpose, since a presentation needs elements that it does not play only then), languages that are BCP 47 tags (6.3; a decoder gives any other text as it is, see 6.3-language), events that may be left out (7.1), a state equal to what the unit before leaves and a record for every element not at its default values (7.2), the base ramps at the ends of a curve, a full fade under a gain curve, and `deviation` (8).

That an encoder writes no bytes and no blocks kept for later editions (2) binds it alone too: a decoder ignores them, and some vectors have them on purpose.

That the first presentation is the default one, and that every element plays without any (6.3), binds players, whose output is not part of this suite.
