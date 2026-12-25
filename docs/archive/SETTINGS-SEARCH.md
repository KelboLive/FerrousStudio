# Settings search

`app/src/settings_diff.rs` (index and ranking) + the box at the top of `app/src/settings_ui.rs`.

The Settings dialog has one search box, pinned above the tabs. It filters **every** setting in the
dialog, across tabs, and every result shows the setting's **current** value formatted by the same
formatter the pending-changes panel uses. Selecting a result switches to its tab, scrolls its row
into view and rings it for 1.5 s.

Nothing is applied or written by searching. The draft is untouched until a value is edited or Apply
is pressed, exactly as before.

## 1. Behaviour

* Typing filters to matching settings from all tabs. A result row reads
  `Section · Label` then the current value, e.g.:

  ```
  Stream · Bitrate                       4,500 kbps
  Recording · Bitrate                    40,000 kbps
  Stream · Audio bitrate                 160 kbps
  Recording · Audio bitrate              192 kbps
  ```

  The label is the diff panel's label with a redundant section prefix removed
  (`Stream bitrate` in Stream reads `Bitrate`), so the row is not `Stream · Stream bitrate`.
* Results are ranked (§3), the first is selected, and the count is shown above the list.
* **Selecting** (click or Enter) switches to the result's tab, clears the search, scrolls the row
  into view and paints the same focus ring the pending-changes rows use for **1.5 s**. Rows the
  dialog does not draw with a label (a destination's encoder, a setting not exposed in this dialog)
  still switch to the right tab and ring the tab instead — never a fake field.
* No result: `Nothing matching 'xyz'`, plus `Did you mean …?` when a label or one of its words is
  within a small edit distance (2 edits, or 1 for a query of three characters or fewer). The hint
  names the closest label, preferring the shorter one on a tie. A short line under it names the
  kinds of things that match (label, tab, key path, or a value such as `1440p`, `mkv`, `nvenc`).
* The box matches case- and accent-insensitively (`interface` finds `Interface style`,
  `Interfáce` too). It matches the label, the section name, the raw key path (`video.fps`) and value
  synonyms (`x264`, `mkv`, `1440p`, `opus`, …).

## 2. Keyboard map

| key | effect |
| --- | --- |
| `Ctrl+F` | focus the search box (anywhere in the dialog) |
| `Up` / `Down` | move the selected result (wraps; the list scrolls to keep it visible) |
| `Enter` | open the selected result (the first one until an arrow is pressed) |
| `Esc` | clear the search; a second `Esc` closes the dialog as before |
| `Esc` while a combo/menu is open | closes that popup first (unchanged) |

`Esc` with an empty box closes the dialog, so the old behaviour is one keystroke away.

## 3. Ranking

Scores are buckets, best first; ties are broken by shorter label, then tab order, then label:

| score | match |
| --- | --- |
| 0 | label equals the query |
| 1 | label starts with the query |
| 2 | a word in the label starts with the query |
| 3 | label contains the query |
| 4 | section name contains the query |
| 5 | a value synonym contains the query (enum label, encoder name, standard resolution, …) |
| 6 | key path contains the query |

Exact prefix before substring before path, as specified. `results` is deduplicated by key path, so a
field appears once even when its label, a synonym and its path all match.

### Example queries (asserted in `example_queries_document_the_wording`)

Draft: bitrate 4,500 kbps, canvas/output 2560×1440, stream and recording encoders `h264_nvenc`.

`bitrate`

```
Stream · Bitrate  4,500 kbps
Recording · Bitrate  40,000 kbps
Stream · Audio bitrate  160 kbps
Recording · Audio bitrate  192 kbps
```

`nvenc`

```
Stream · Encoder  NVIDIA NVENC H.264 (h264_nvenc)
Recording · Encoder  NVIDIA NVENC H.264 (h264_nvenc)
```

`1440p`

```
Video · Canvas resolution  2560 × 1440 (1440p)
Video · Output resolution  2560 × 1440 (1440p)
```

A miss, `bittrate`, shows `Nothing matching 'bittrate'` and `Did you mean Stream bitrate?`.

## 4. The index (no second label table)

`settings_diff::index()` is built once (`OnceLock`) from the **same `LABELS` table** the pending
panel uses, plus the section names:

* every `LABELS` entry becomes a `Field` with its key path, label, section, paths and keywords;
* `Settings::default()` is walked for leaves the table does not name, so a future field is still
  reachable by its key path (with the readable path fallback as its label);
* a resolution pair (`*_width` + `*_height`) is one field carrying both paths, so `base_height`
  finds it and its result value shows the pair;
* **keywords** are value synonyms, not labels: encoder names/display names/vendors from
  `ferrous_encode::catalog`, every container label and extension, audio-codec labels, rate-control
  and effort labels, standard resolutions (`480p`…`4320p`, `4k`, `8k`), frame rates, theme names,
  Link codec presets/labels and hotkey action labels. They are built with the same label functions
  the dropdowns use.
* The index is deduplicated by key path (`the_index_has_no_duplicates`).

A new labelled field is therefore searchable with no search code, and an unlabelled one is
reachable by its key path.

## 5. Where the value comes from

`settings_diff::field_value(field, draft_json)` formats the **draft's** current value with
`format_value`, so a result reads exactly like the pending panel would read it after applying:
`4,500 kbps`, `2560 × 1440 (1440p)`, `NVIDIA NVENC H.264 (h264_nvenc)`, `Matroska (.mkv),
crash-safe`, `Ctrl + F9`, `On`, `Videos › Ferrous Studio`. The value is live while the dialog is
open; changing a setting updates its result row immediately.

## 6. The jump

`SettingsWindow.pending_field` holds `(key_path, Instant)`. Selecting a result sets the tab, clears
the search and stores the path. Each tab asks `pending_field_path()` once per frame and passes it to
its rows; the row whose path matches scrolls itself to the centre and paints the focus ring for
1.5 s, then the state expires. Encoder rows get the same treatment through `encoder_editor`'s
`path_prefix` (`stream.encoder`, `record.encoder`, `destinations.N.encoder`). The tab button keeps a
1.5 s ring as the fallback for rows without a label anchor.

## 7. Tests

Pure, in `settings_diff`:

* `every_labelled_field_is_findable_by_label_and_by_path` — walks the whole `LABELS` table;
* `the_index_has_no_duplicates`;
* `nvenc_finds_both_encoder_fields` — stream **and** record, with the formatted value;
* `value_synonyms_find_the_fields` — `1440p`, `mkv`, `x264`, `opus`;
* `a_miss_suggests_the_nearest_label` — typo suggestion and a far miss with none;
* `ranking_is_exact_then_prefix_then_substring_then_path` — buckets 0/1/2/3/6 in order;
* `search_ignores_case_and_accents`;
* `example_queries_document_the_wording` — the exact §3 strings;
* `result_values_come_from_the_formatter` — bitrate, encoder and resolution values.

`cargo test -p ferrous --bin ferrous settings` covered these plus the existing palette-name and
formatter tests.

## 8. Files

`app/src/settings_diff.rs` (index, `Field`, `search`, `field_value`, ranking, suggestion),
`app/src/settings_ui.rs` (the box, results, keyboard, jump/ring), `docs/archive/SETTINGS-SEARCH.md`.
`app.rs`, `crates/**` and `ui-qt/**` were not touched.
