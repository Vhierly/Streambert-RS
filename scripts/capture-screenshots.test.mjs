import test from "node:test";
import assert from "node:assert/strict";
import { isReadOnlyGraphQLQuery } from "./capture-screenshots.mjs";

test("rejects mutation prefixed by a GraphQL comment", () => {
  assert.equal(isReadOnlyGraphQLQuery("# benign\nmutation { x }"), false);
  assert.equal(
    isReadOnlyGraphQLQuery("  # comment\n  # second\n  subscription { x }"),
    false,
  );
});

test("rejects mutation appearing after a valid query operation", () => {
  assert.equal(
    isReadOnlyGraphQLQuery("query A { Media { id } }\n# gap\nmutation B { x }"),
    false,
  );
});

test("allows normal read-only queries", () => {
  assert.equal(
    isReadOnlyGraphQLQuery("query { Media(id: 1) { id title } }"),
    true,
  );
  assert.equal(
    isReadOnlyGraphQLQuery("# leading comment\nquery MediaQuery($id: Int) { Media(id: $id) { id } }"),
    true,
  );
  assert.equal(isReadOnlyGraphQLQuery("{ Media(id: 1) { id } }"), true);
});

test("allows mutation words inside fields, aliases, strings, and names", () => {
  assert.equal(isReadOnlyGraphQLQuery("query { mutation: Media(id: 1) { id } }"), true);
  assert.equal(isReadOnlyGraphQLQuery("query mutation { Media(id: 1) { id } }"), true);
  assert.equal(
    isReadOnlyGraphQLQuery('query { Media(search: "mutation { x }") { id } }'),
    true,
  );
  assert.equal(
    isReadOnlyGraphQLQuery('query { Media(note: """subscription { x }""") { id } }'),
    true,
  );
});
