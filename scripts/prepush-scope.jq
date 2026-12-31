def grow(f): ([.[], (.[] | f)] | unique) as $n | if ($n | length) == length then . else ($n | grow(f)) end;

def resolved_graph:
  (.packages | map({key: .id, value: ({name, source, edition, rust_version, links} + if .source == null then {} else {version} end)}) | from_entries) as $pkgs
  | (.resolve.nodes | map({key: .id, value: .}) | from_entries) as $nodes
  | [.workspace_members[] as $m
      | {key: $pkgs[$m].name,
         value: ([$m] | grow($nodes[.].deps[].pkg) | map($pkgs[.] + {features: $nodes[.].features}) | sort_by(.name, .source))}]
  | from_entries;

def members_tsv:
  .packages[] | [.name, (.manifest_path | ltrimstr($ARGS.named.root) | sub("/?Cargo.toml$"; "") | if . == "" then "." else . end)] | @tsv;

def selection:
  $ARGS.named as {$root, $files, $graph, $every_clippy, $every_crate, $embeds}
  | (.packages | map({name, dir: (.manifest_path | sub("/Cargo.toml$"; "/") | ltrimstr($root)), deps: [.dependencies[] | select(.path != null) | .name]})
    | if any(.[]; .dir | startswith("/")) then error("manifest outside the snapshot") else . end) as $pkgs
  | ($files | split("\n") | map(select(length > 0))) as $fs
  | ([$pkgs[].name] | sort) as $all
  | ([$fs[] as $f | [$pkgs[] | select(.dir as $d | $f | startswith($d))] | max_by(.dir | length) | .name? // empty]
      + [$embeds | split("\n")[] | select(length > 0) | split("\t") | select(.[1] as $p | any($fs[]; . == $p or startswith($p + "/"))) | .[0]]
      + $graph
      | grow(. as $d | $pkgs[] | select(.deps | index($d)) | .name)) as $affected
  | (if $every_crate != "" then $all else $affected end) as $test
  | (if $every_clippy != "" then $all else $test end) as $clippy
  | ($clippy[] | "crate \(.) for=clippy"), ($test[] | "crate \(.) for=test");
