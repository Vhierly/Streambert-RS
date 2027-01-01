// Warm the lazy demo runtime before any test's waitFor clock starts. Under the
// default full-suite concurrency, a first-time Vite transform can outlast
// Testing Library's 1s timeout and look like a failed dynamic import.
import "./lib/demo/runtime";
