// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Print the occurrences in a Swift index store for oracle.py, tab separated:
// file, line, UTF-8 column (both one-based), D or R, kind, subkind, USR, name.
//
// clang index.c -I TOOLCHAIN/usr/local/include -L TOOLCHAIN/usr/lib -lIndexStore
#include <indexstore/indexstore.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static indexstore_t store;

static void put(indexstore_string_ref_t s) { printf("%.*s", (int)s.length, s.data); }

static bool occurrence(void *path, indexstore_occurrence_t o) {
  uint64_t roles = indexstore_occurrence_get_roles(o);
  indexstore_symbol_t s = indexstore_occurrence_get_symbol(o);
  unsigned line, column;
  indexstore_occurrence_get_line_col(o, &line, &column);
  put(*(indexstore_string_ref_t *)path);
  printf("\t%u\t%u\t%s\t%d\t%d\t", line, column,
         roles & (INDEXSTORE_SYMBOL_ROLE_DEFINITION | INDEXSTORE_SYMBOL_ROLE_DECLARATION) ? "D" : "R",
         indexstore_symbol_get_kind(s), indexstore_symbol_get_subkind(s));
  put(indexstore_symbol_get_usr(s));
  printf("\t");
  put(indexstore_symbol_get_name(s));
  printf("\n");
  return true;
}

static bool dependency(void *unused, indexstore_unit_dependency_t d) {
  if (indexstore_unit_dependency_get_kind(d) != INDEXSTORE_UNIT_DEPENDENCY_RECORD) return true;
  indexstore_string_ref_t path = indexstore_unit_dependency_get_filepath(d);
  indexstore_string_ref_t name = indexstore_unit_dependency_get_name(d);
  char *record = strndup(name.data, name.length);
  indexstore_record_reader_t reader = indexstore_record_reader_create(store, record, 0);
  free(record);
  if (!reader) return true;
  indexstore_record_reader_occurrences_apply_f(reader, &path, occurrence);
  indexstore_record_reader_dispose(reader);
  return true;
}

static bool unit(void *unused, indexstore_string_ref_t s) {
  char *name = strndup(s.data, s.length);
  indexstore_unit_reader_t reader = indexstore_unit_reader_create(store, name, 0);
  free(name);
  if (!reader) return true;
  if (!indexstore_unit_reader_is_system_unit(reader)) indexstore_unit_reader_dependencies_apply_f(reader, 0, dependency);
  indexstore_unit_reader_dispose(reader);
  return true;
}

int main(int argc, char **argv) {
  indexstore_error_t error = 0;
  store = indexstore_store_create(argv[1], &error);
  if (!store) return fprintf(stderr, "%s\n", indexstore_error_get_description(error)), 1;
  indexstore_store_units_apply_f(store, 0, 0, unit);
  return 0;
}
