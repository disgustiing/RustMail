import assert from "node:assert/strict";
import { test } from "node:test";

import {
  MAX_FRAME_HEIGHT,
  MAX_DIRECTION_STREAK,
  MIN_FRAME_HEIGHT,
  createHeightState,
  decideFrameHeight,
} from "../src/lib/frameSizing.ts";

test("стабильное измерение принимается и ограничено снизу", () => {
  let state = createHeightState();
  let decision = decideFrameHeight(state, 42);
  assert.equal(decision.height, MIN_FRAME_HEIGHT);
  state = decision.state;

  decision = decideFrameHeight(state, 640.2);
  assert.equal(decision.height, 641);
  state = decision.state;

  // Та же высота (дрожание в пределах округления) — не рост
  decision = decideFrameHeight(state, 641);
  assert.equal(decision.height, 641);
  assert.equal(decision.state.runaway, false);
});

test("петля «высота → контент → высота» уводит в резервный режим без зависания", () => {
  // Так ведёт себя письмо с min-height:100vh: каждый шаг +16px полей body
  let state = createHeightState();
  let height: number | null = 200;
  let steps = 0;
  while (steps < 50) {
    steps += 1;
    const measured = (height ?? 0) + 16;
    const decision = decideFrameHeight(state, measured);
    state = decision.state;
    height = decision.height;
    if (height === null) break;
  }
  assert.equal(height, null);
  assert.equal(state.runaway, true);
  // первый шаг — стабильная начальная высота, дальше MAX_DIRECTION_STREAK
  // допустимых ростов и следующий, который переводит в резервный режим
  assert.equal(steps, MAX_DIRECTION_STREAK + 2);
});

test("догрузка картинок парой шагов не считается петлёй", () => {
  let state = createHeightState();
  for (const measured of [400, 520, 610, 610, 700]) {
    const decision = decideFrameHeight(state, measured);
    state = decision.state;
    assert.equal(decision.height, measured);
  }
  assert.equal(state.runaway, false);
});

test("слишком большая или нечисловая высота сразу включает резервный режим", () => {
  assert.equal(decideFrameHeight(createHeightState(), MAX_FRAME_HEIGHT + 1).height, null);
  assert.equal(decideFrameHeight(createHeightState(), Number.NaN).height, null);

  const runaway = decideFrameHeight(createHeightState(), MAX_FRAME_HEIGHT + 1).state;
  const after = decideFrameHeight(runaway, 300);
  assert.equal(after.height, null);
  assert.equal(after.state.runaway, true);
});
