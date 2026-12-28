#!/usr/bin/env bash
# Checks "the rule of four" from AGENTS.md over tracked, non-hidden files:
#   - at most 4 files and at most 8 subdirectories in any directory;
#   - dotfiles and dot-directories are excluded;
#   - the repository root holds only the files allowed by AGENTS.md.
# Usage: .github/scripts/rule-of-four.sh   (run from anywhere inside the repository)
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"

# Capture NUL-delimited tracked paths into a temp file so a failed git command
# cannot be masked by downstream parsing, and macOS bash 3.2 needs no mapfile.
tmp_list="$(mktemp)"
trap 'rm -f "$tmp_list"' EXIT
git ls-files --unmerged -z > "$tmp_list"
if [[ -s "$tmp_list" ]]; then
  echo "error: unmerged Git index entries; resolve conflicts before checking the rule of four" >&2
  exit 1
fi
git ls-files -z > "$tmp_list"

perl -0 -e '
  use strict;
  use warnings;

  my %root_ok = map { $_ => 1 } qw(LICENSE README.md AGENTS.md CLAUDE.md Cargo.toml Cargo.lock);
  my (%files, %dirs, %seen);
  my $bad = 0;

  open my $fh, "<:raw", $ARGV[0] or die "failed to open path list: $!\n";
  while (my $path = <$fh>) {
    chomp $path;
    next if $path eq "";
    my @parts = split m{/}, $path, -1;
    next if grep { substr($_, 0, 1) eq "." } @parts;
    my $parent = ".";
    for my $i (0 .. $#parts - 1) {
      my $child = $parent eq "." ? $parts[$i] : "$parent/$parts[$i]";
      if (!$seen{$child}++) {
        $dirs{$parent}++;
      }
      $parent = $child;
    }
    if ($parent eq ".") {
      if (!$root_ok{$path}) {
        print "root: $path is not an allowed root file\n";
        $bad = 1;
      }
    } else {
      $files{$parent}++;
    }
  }
  close $fh or die "failed to close path list: $!\n";

  for my $d (sort keys %files) {
    if ($files{$d} > 4) {
      print "$d: $files{$d} files (max 4)\n";
      $bad = 1;
    }
  }
  for my $d (sort keys %dirs) {
    if ($dirs{$d} > 8) {
      print "$d: $dirs{$d} subdirectories (max 8)\n";
      $bad = 1;
    }
  }
  exit($bad ? 1 : 0);
' "$tmp_list"

echo "rule of four: ok"
