# DEF-054b — redb per-table measurement (2026-12-18, copies of the 12-17 and 12-18 backups)

Measurement for the Opus production-readiness review (B5) and the rebuild decision. Tool:
`crates/core/examples/redb_table_stats.rs` (read-only over redb table metadata; refuses a locked file).
Copies on the host under `/var/tmp/amem-stats-20261218/` (never the live file): `t17.redb` =
`amem-20261217T053000Z/agent-memory.redb` (539,504,640 B), `t18.redb` =
`amem-20261218T053000Z/agent-memory.redb` (4,295,503,872 B).

## Headline

- Database stats 12-17: allocated_pages=97,794 (~400 MB) · stored_bytes=208,142,254 (~208 MB) ·
  metadata=12.6 MB · fragmented=318 MB.
- Database stats 12-18: allocated_pages=513,053 (~2.10 GB) · stored_bytes=1,144,924,314 (~1.14 GB) ·
  metadata=108 MB · fragmented=3.04 GB. The file is sparse: 4.29 GB apparent vs 2.3 GB `du`.
- **The growth is the 12-18 code-graph indexing**: `code_files` 316 -> 4,344 entries (stored 6 -> 301 MB),
  `entity` 13,347 -> 159,548 (4.8 -> 82.6 MB), `relation` 27,554 -> 483,700 (9.9 -> 312.3 MB),
  `entity_by_item` 19,737 -> 165,938 (0.5 -> 19.7 MB), `relation_by_entity` 55,108 -> 967,400
  (7.3 -> 248.1 MB). Those five tables hold 964.1 MB of 1144.9 MB stored bytes
  (84.2 %). `items`, `archive`, `vectors` are flat (36 MB, 64 MB, 65 MB).
- Rebuild projection: a fresh file holding the live tables (~1.14 GB stored + 0.11 GB metadata tree
  overhead) lands around 1.3-1.8 GB apparent (vs 4.29 GB now) and is copied 1:1 by backups.
  Cutting `pi-improved` out of the code graph (~3 644 of 4 344 files) would remove most of the
  code-graph payload and bring it near the 12-17 size (~0.5-0.6 GB) — an operator decision.

## 12-17 table (raw)

```
file=/var/tmp/amem-stats-20261218/t17.redb apparent_bytes=539504640
database allocated_pages=97794 page_size=4096 leaf_pages=91255 branch_pages=4201 stored_bytes=208142254 metadata_bytes=12562630 fragmented_bytes=318111628 tree_height=7
kind	table	entries	leaf_pages	branch_pages	stored_bytes	metadata_bytes	fragmented_bytes	tree_height
table	archive	92631	24276	794	63514425	2978790	36394209	4
table	archive_versions	0	0	0	0	0	0	0
table	code_files	316	315	11	6010895	25338	2737399	3
table	entity	13347	1971	54	4797763	242726	3483287	3
table	global_keys	39780	1029	41	2136530	249968	1996222	3
table	items	43585	15438	561	36088567	1648274	29343351	4
table	meta	0	0	0	0	0	0	0
table	pending_vectors	0	0	0	0	0	0	0
table	relation	27554	4187	321	9939589	952886	7572293	4
table	usage	12566	400	15	974000	138654	587186	3
table	vectors	40651	34835	1352	64608659	3344759	80268534	4
multimap	entity_by_item	19737	230	47	544994	182653	406945	5
multimap	relation_by_entity	55108	2752	689	7318154	1136688	5639494	6
multimap	shared_index	7	1	0	348	192	3556	1
multimap	tag_index	189988	4725	260	9940079	1386817	9091664	6
multimap	topic_index	43608	1096	55	2268251	272144	2174101	5
```

## 12-18 table (raw)

```
file=/var/tmp/amem-stats-20261218/t18.redb apparent_bytes=4295503872
database allocated_pages=513053 page_size=4096 leaf_pages=348691 branch_pages=63028 stored_bytes=1144924314 metadata_bytes=108136650 fragmented_bytes=3041734300 tree_height=10
kind	table	entries	leaf_pages	branch_pages	stored_bytes	metadata_bytes	fragmented_bytes	tree_height
table	archive	92905	24354	797	63725007	2989221	36504972	4
table	archive_versions	0	0	0	0	0	0	0
table	code_files	4344	4329	225	301308134	517531	129606015	4
table	entity	159548	33928	2632	82633432	6953122	60392582	5
table	global_keys	40166	1039	41	2155007	252312	2016361	3
table	items	43965	15592	567	36462014	1663786	29667096	4
table	meta	4	1	0	333	36	3727	1
table	pending_vectors	0	0	0	0	0	0	0
table	relation	483700	124507	16940	312319947	42072810	224974155	7
table	usage	12711	407	16	985524	140447	606637	3
table	vectors	41031	35154	1365	65210850	3374071	80996903	5
multimap	entity_by_item	165938	8100	2396	19730291	2333001	20928324	7
multimap	relation_by_entity	967400	95396	37732	248091516	46165551	251104853	9
multimap	shared_index	7	1	0	348	192	3556	1
multimap	tag_index	191556	4776	261	10015149	1397285	9219118	6
multimap	topic_index	43988	1107	55	2286762	274544	2198246	5
```
