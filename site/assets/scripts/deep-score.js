import { num } from './format.js';

// The sealed net mean ranges from −3 to +1. Give each side of break-even
// half of the display scale. Never round before comparing or plotting runs.
export function scoreIndex(net) {
  return Number.isFinite(net) ? 50 + 50 * (net < 0 ? net / 3 : net) : null;
}

export function formatScore(net) {
  return num(scoreIndex(net), 1);
}
