<!--
=============================================================================
 File        : README.md (test vectors)
 Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
 Description : Where the binary test vectors come from.
 Author      : Rocky Cooper (id10tmau5)
 Version     : 1.0.0
 Created     : 2026-12-21
 License     : MIT
=============================================================================
-->

# Test vectors

Reference outputs that the engine must match exactly. They were made with independent implementations:

| File | Made with | Checked by |
|---|---|---|
| `snappy.bin` | python-snappy (1,136 bytes when decompressed) | `decoders::tests::snappy_matches_reference` (length and SHA-256) |
| `leveldb-table.ldb` | Real LevelDB, via the `classic-level` Node package (151 keys) | `decoders::tests::leveldb_from_real_leveldb` |
| `sample.gz`, `sample.zip` | Python's standard library (`gzip`, `zipfile`: one deflated entry, one stored entry) | `decoders::tests::gzip_and_zip` |
| `relink-original.bin`, `relink-expected.bin`, `relink-local.bin` | ProPresenter-shaped protobuf messages built and parsed with Google's protobuf runtime, rewritten by a reference prototype | `relink::tests::matches_reference_vector` |

The relink pair contains a link inside a URL message (rewritten 4 times) and the same text inside a plain note string (must stay unchanged).
