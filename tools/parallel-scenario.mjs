import assert from 'node:assert/strict';

function sections(table) {
  return Object.fromEntries(Object.entries(table).map(([name, values]) => [
    name, Object.entries(values).map(([key, value]) => [key, String(value)]),
  ]));
}

// Script actual battle requests. Keep the simulation as the only source of randomness.
export function parallelScenario({ profile, size = 'quick', seed = 43, ticks = 32 }) {
  assert.ok(profile === 'ra2' || profile === 'yuri');
  assert.ok(['quick', 'stress', 'wide', 'timed', 'opening'].includes(size));
  assert.ok(Number.isSafeInteger(ticks) && ticks > 0);
  assert.ok(Number.isSafeInteger(seed) && seed >= 0 && seed <= 0xffffffff);
  const cpu = profile === 'ra2'
    ? { country: 'Russians', yard: 'NACNST', power: 'NAPOWR', tank: 'HTNK' }
    : { country: 'YuriCountry', yard: 'YACNST', power: 'YAPOWR', tank: 'LTNK' };
  // The stress roster stays above the 2,048-unit split even while patients
  // are off the field. The quick run exercises the same orders below it.
  const [columns, rows] = { quick: [8, 4], stress: [32, 34], wide: [48, 44], timed: [48, 44], opening: [16, 10] }[size];
  const dense = size === 'timed';
  const width = dense ? 320 : 4 * columns + 32;
  const height = dense ? 256 : 2 * rows + 24;
  const mid = width / 2;
  const yard = { Strength: 1000, Factory: 'BuildingType', ConstructionYard: 'yes', TechLevel: -1, Cost: 5000 };
  // Interleave both sides for dense, delayed guard searches with live combat.
  const tank = { Strength: dense ? 5000 : 500, Primary: 'Cannon', Armor: 'heavy', Speed: 7, Sight: 6, Cost: 700 };
  const rules = sections({
    General: { IRepairRate: '0.001', IRepairStep: 20, NormalTargetingDelay: dense ? 2 : 0 },
    Repair: { Rate: '0.01' },
    BuildingTypes: ['GACNST', cpu.yard, cpu.power, 'HOSP'],
    VehicleTypes: ['MTNK', cpu.tank],
    InfantryTypes: ['GI'],
    GI: { Strength: 100, Speed: 4 },
    GACNST: { ...yard, Owner: 'Americans' },
    [cpu.yard]: { ...yard, Owner: cpu.country },
    [cpu.power]: { Strength: 750, Cost: 20, Power: 200, Prerequisite: cpu.yard, Owner: cpu.country, TechLevel: 1 },
    HOSP: { Strength: 1000, TechLevel: -1, Hospital: 'yes' },
    MTNK: { ...tank, Owner: 'Americans' },
    [cpu.tank]: { ...tank, Owner: cpu.country },
    Cannon: { Damage: 45, Range: 6, ROF: 8, Warhead: 'AP' },
    AP: { Verses: Array(11).fill('100%').join(',') },
  });
  const units = [];
  const health = [100, 240, 800];
  const types = {};
  // Input health is relative to the wire default for each kind, before Strength scaling.
  function add(side, kind, type, x, y, hp = health[kind]) {
    const id = units.length + 1;
    types[id] = type;
    units.push({ id, side, kind, x, y, hp });
    return id;
  }
  if (size === 'opening') {
    // A full solo roster, with three soldiers sharing each of three cells per side.
    // Side IDs 2 and 3 are reserved for scenario actors.
    const skirmishSeats = [], skirmishCountries = [], infantrySpots = [];
    const spacing = 16;
    for (let i = 0; i < columns * rows; i++) {
      const side = i < 2 ? i : i + 2;
      skirmishSeats.push({ side, team: 0, cpu: side ? 2 : 0 });
      skirmishCountries.push([side, side ? cpu.country : 'Americans']);
      const x = (i % columns) * spacing + 4;
      const y = Math.floor(i / columns) * spacing + 4;
      add(side, 2, side ? cpu.yard : 'GACNST', x, y);
      for (let group = 0; group < 3; group++) {
        add(side, 1, side ? cpu.tank : 'MTNK', x + group, y + 4);
        for (const slot of [2, 3, 4]) {
          infantrySpots.push([add(side, 0, 'GI', x + group, y + 6), slot]);
        }
      }
    }
    const last = skirmishSeats.at(-1).side;
    const start = {
      op: 'start', profileId: profile, width: columns * spacing, height: rows * spacing,
      units, types, rules, skirmishSeats, skirmishCountries, playerCountry: 'Americans',
      blocked: [], simulationSeed: seed, skirmishAi: true, startingCredits: 10000,
      infantrySpots, openingRefunds: [[0, 75], [last, 150]],
      openingEscorts: units.filter(u => u.kind !== 2).map(u => u.id),
    };
    const [[scout], [peer], ...rest] = infantrySpots;
    const openings = [
      start,
      { ...start, infantrySpots: [[scout, 3], [peer, 2], ...rest] },
      { ...start, openingRefunds: [[0, 75]] },
      { ...start, openingEscorts: [] },
      { ...start, infantrySpots: [...infantrySpots].reverse() },
    ];
    const move = { op: 'move', ids: [scout], x: 4, y: 13 };
    const requests = [
      ...openings, move,
      ...Array.from({ length: ticks }, () => ({ op: 'step', ticks: 1 })),
    ];
    let initial;
    function verify(index, state, stamp) {
      assert.ifError(state.error);
      assert.equal(state.tick, Math.max(0, index - openings.length));
      if (index < openings.length) {
        assert.equal(state.units.length, units.length);
        assert.equal(state.credits, 10075);
        if (index === 0) initial = stamp;
        else if (index === openings.length - 1) assert.equal(stamp, initial, 'spot order changed the opening');
        else assert.notEqual(stamp, initial, 'lost sub-cell, AI refund or escort order');
      }
      if (state.tick === 32) assert.equal(state.units.find(u => u.id === scout).y, move.y);
    }
    return { requests, verify };
  }

  const movers = [];
  const admissions = [];
  const attacker = add(0, 1, 'MTNK', mid - 4, 7);
  const scout = add(0, 1, 'MTNK', 4, 15);
  // Each half of the roster has its own facility and a mobile force.
  for (const side of [0, 1]) {
    add(side, 2, side ? cpu.yard : 'GACNST', side ? width - 6 : 5, 5);
    const x = side ? 16 : 10;
    const hospital = add(0, 2, 'HOSP', x, 5);
    const patient = add(0, 0, 'GI', x - 1, 5, 50);
    admissions.push({ op: 'enterFacility', ids: [patient], target: hospital });
    for (let row = 0; row < rows; row++) {
      for (let col = 0; col < columns; col++) {
        const x = dense ? mid + 2 * col - columns + side : mid + (side ? 1 : -1) * (10 + 2 * col);
        const id = add(side, 1, side ? cpu.tank : 'MTNK', x, 20 + 2 * row);
        if (!side && col < 2) movers.push(id);
      }
    }
  }
  const target = add(1, 2, 'HOSP', mid + 5, 7);
  const start = {
    op: 'start', profileId: profile, width, height, units, types, rules,
    blocked: [14, 15, 16].map(y => y * width + 8),
    simulationSeed: seed, startingCredits: 10000, skirmishAi: true,
    skirmishSeats: [{ side: 0, team: 0, cpu: 0 }, { side: 1, team: 0, cpu: 2 }],
    skirmishCountries: [[0, 'Americans'], [1, cpu.country]], playerCountry: 'Americans',
  };
  const requests = [
    start,
    ...admissions,
    { op: 'move', ids: [scout], x: 14, y: 15 },
    { op: 'attack', ids: [attacker], target },
    { op: 'attackMove', ids: movers, x: mid + 5, y: 20 + rows },
  ];
  const lastOrder = requests.length - 1;
  for (let tick = 0; tick < ticks; tick++) requests.push({ op: 'step', ticks: 1 });

  function verify(index, state) {
    assert.ifError(state.error);
    assert.equal(state.tick, Math.max(0, index - lastOrder));
    if (index === 0) assert.equal(state.units.length, units.length);
    if (index === lastOrder) {
      for (const { ids: [patient] } of admissions) {
        assert.ok(!state.units.some(u => u.id === patient), 'hospital did not admit its patient');
      }
    }
    // Check observable effects independently of any particular digest or thread count.
    if (state.tick === 16) {
      const live = new Map(state.units.map(u => [u.id, u]));
      for (const { ids: [patient] } of admissions) {
        assert.equal(live.get(patient)?.hp, 100, 'patient did not recover and return');
      }
      assert.ok(live.get(scout).x > 8, 'scout did not pass the obstacle');
      assert.ok(live.get(target).hp < 1000, 'ordered attack did not damage its target');
      if (dense) return;
      function moved(unit) {
        const now = live.get(unit.id);
        return now && (now.x !== unit.x || now.y !== unit.y);
      }
      assert.ok(movers.some(id => moved(units[id - 1])), 'formation did not advance');
      assert.ok(units.some(u => u.side === 1 && u.kind === 1 && moved(u)),
        'AI did not move to defend its facility');
    }
    if (dense && state.tick === 64) {
      for (const side of [0, 1]) {
        assert.ok(state.units.some(u => u.side === side && u.kind === 1 && u.id > 2 && u.hp < tank.Strength),
          'dense guards did not exchange fire');
      }
    }
    if (state.tick === 32) {
      assert.ok(state.units.some(u => u.side === 1 && u.typeId === cpu.power),
        'AI did not construct its power plant');
    }
  }
  return { requests, verify };
}
