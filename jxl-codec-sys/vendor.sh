#!/usr/bin/env bash
# Replaces libjxl/ with libjxl's sources at TAG: the library and the parts of
# brotli, highway and skcms its CMake build reads. Test data, other language
# bindings and the dependencies a static library build doesn't use are left
# out, which keeps the copy small enough for a git dependency and a package.
# Don't edit libjxl/ by hand: change this script and run it again.
set -euo pipefail

TAG=v0.13.0
COMMIT=5a7da83447212fe4900fc29ce97430b881caa67e

here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

src="$tmp/libjxl"
git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$TAG" https://github.com/libjxl/libjxl.git "$src"
test "$(git -C "$src" rev-parse HEAD)" = "$COMMIT"
git -C "$src" submodule update --quiet --init --depth 1 \
  third_party/brotli third_party/highway third_party/skcms

dst="$here/libjxl"
rm -rf "$dst"
mkdir -p "$dst/third_party/brotli" "$dst/third_party/highway" "$dst/third_party/skcms"

cp -r "$src"/{AUTHORS,CMakeLists.txt,LICENSE,PATENTS,cmake,cmake_uninstall.cmake.in,lib,tools} "$dst/"
cp "$src"/third_party/{CMakeLists.txt,testing.cmake,skcms.cmake} "$dst/third_party/"
cp -r "$src"/third_party/brotli/{CMakeLists.txt,LICENSE,c,docs,scripts} "$dst/third_party/brotli/"
cp -r "$src"/third_party/highway/{CMakeLists.txt,CMakeLists.txt.in,LICENSE,LICENSE-BSD3,cmake,hwy,libhwy.pc.in,libhwy-contrib.pc.in,libhwy-test.pc.in} \
  "$dst/third_party/highway/"
cp -r "$src"/third_party/skcms/{LICENSE,skcms.cc,skcms.h,src} "$dst/third_party/skcms/"

echo "libjxl $TAG ($COMMIT)" > "$dst/VERSION"
