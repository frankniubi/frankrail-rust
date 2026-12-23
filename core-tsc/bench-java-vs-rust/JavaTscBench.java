import org.mtr.core.data.*;
import org.mtr.core.generated.data.VehicleSchema;
import org.mtr.core.path.PathFinder;
import org.mtr.core.path.SidingPathFinder;
import org.mtr.core.simulation.Simulator;
import org.mtr.core.tool.Vector;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArraySet;

import java.io.BufferedWriter;
import java.io.FileWriter;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.*;

/**
 * Standalone Java MTR 4.0.5 differential golden generator & wall-clock benchmark driver.
 * Compiles and runs directly against dist/MTR-fabric-4.0.5+1.20.1-frankrail-20261211.jar
 * over the exact production world2 data in jcm-accel/run/saves/jcmbench/mtr.
 */
public final class JavaTscBench {

    private static final int RAIL_EVAL_PASSES = 10;
    private static final int RAIL_EVAL_SAMPLES = 11;
    private static final int SIM_DIFF_TICKS = 200;
    private static final long SIM_DIFF_DT_MS = 50L;
    private static final int SIM_BENCH_WARMUP_TICKS = 50;
    private static final int SIM_BENCH_TICKS = 500;
    private static final long SIM_BENCH_DT_MS = 50L;
    private static final int PLATFORM_QUERY_COUNT = 2000;
    private static final int PLATFORM_QUERY_PASSES = 3;
    private static final int RAIL_RADIUS_QUERY_COUNT = 1000;
    private static final int RAIL_RADIUS_QUERY_PASSES = 5;
    private static final int PATHFIND_MAX_CASES = 60;
    private static final int PATHFIND_PASSES = 2;
    private static final int PATHFIND_STEP_CAP = 500_000;

    @SuppressWarnings("unchecked")
    public static void main(String[] args) throws Exception {
        if (args.length < 2) {
            System.err.println("Usage: java -cp <mtr.jar>;<classes> JavaTscBench <mtr_root_dir> <out_golden.json | --standalone-rss>");
            System.exit(1);
        }
        final Path mtrRoot = Path.of(args[0]);
        final String outJsonPath = args[1];

        // Reflection accessors for private Simulator.tick(long), Siding.vehicles, VehicleSchema fields, SidingPathFinder.tick
        final Method simTickMethod = Simulator.class.getDeclaredMethod("tick", long.class);
        simTickMethod.setAccessible(true);

        if ("--standalone-rss".equals(outJsonPath)) {
            final long t0 = System.nanoTime();
            final Simulator s0 = new Simulator("minecraft/overworld", new String[]{"minecraft/overworld"}, mtrRoot, false);
            final double initMs = (System.nanoTime() - t0) / 1e6;
            final long t1 = System.nanoTime();
            for (int t = 0; t < SIM_BENCH_TICKS; t++) {
                simTickMethod.invoke(s0, SIM_BENCH_DT_MS);
            }
            final double tickMs = (System.nanoTime() - t1) / 1e6;
            final Runtime rt = Runtime.getRuntime();
            final double usedMb = (rt.totalMemory() - rt.freeMemory()) / (1024.0 * 1024.0);
            final double committedMb = rt.totalMemory() / (1024.0 * 1024.0);
            System.out.printf(Locale.ROOT,
                    "{\"init_ms\":%.3f,\"sim_500_ticks_ms\":%.3f,\"used_heap_mb\":%.2f,\"committed_heap_mb\":%.2f}%n",
                    initMs, tickMs, usedMb, committedMb);
            return;
        }

        final Field sidingVehiclesField = Siding.class.getDeclaredField("vehicles");
        sidingVehiclesField.setAccessible(true);

        final Field vehProgressField = VehicleSchema.class.getDeclaredField("railProgress");
        vehProgressField.setAccessible(true);

        final Field vehSpeedField = VehicleSchema.class.getDeclaredField("speed");
        vehSpeedField.setAccessible(true);

        final Method spfTickMethod = SidingPathFinder.class.getDeclaredMethod("tick", long.class);
        spfTickMethod.setAccessible(true);

        final Field pfTotalTimeField = PathFinder.class.getDeclaredField("totalTime");
        pfTotalTimeField.setAccessible(true);

        // 1. Timed load & sync (real cold-ish load into Simulator)
        final long tLoad0 = System.nanoTime();
        final Simulator sim = new Simulator("minecraft/overworld", new String[]{"minecraft/overworld"}, mtrRoot, false);
        final double loadAndSyncMs = (System.nanoTime() - tLoad0) / 1e6;

        int initialVehicles = 0;
        for (Siding s : sim.sidings) {
            ObjectArraySet<Vehicle> vs = (ObjectArraySet<Vehicle>) sidingVehiclesField.get(s);
            initialVehicles += vs.size();
        }
        System.out.printf(Locale.ROOT,
                "[Java] Loaded in %.2f ms: stations=%d platforms=%d rails=%d routes=%d depots=%d sidings=%d lifts=%d vehicles=%d%n",
                loadAndSyncMs, sim.stations.size(), sim.platforms.size(), sim.rails.size(),
                sim.routes.size(), sim.depots.size(), sim.sidings.size(), sim.lifts.size(), initialVehicles);

        // 2. Deterministic golden RailMath cases across ALL rails (every rail × 5 samples fwd+rev for golden)
        final List<Rail> railList = new ArrayList<>(sim.rails);
        railList.sort(Comparator.comparing(Rail::getHexId));

        // 3. Build deterministic platform queries & rail-radius queries from real station/platform coordinates
        final List<Platform> platList = new ArrayList<>(sim.platforms);
        platList.sort(Comparator.comparingLong(Platform::getId));

        final long[][] platQueries = new long[PLATFORM_QUERY_COUNT][4]; // x, y, z, radius
        final boolean[] pqHit = new boolean[PLATFORM_QUERY_COUNT];
        final long[] pqId = new long[PLATFORM_QUERY_COUNT];
        final double[] pqDist = new double[PLATFORM_QUERY_COUNT];

        final Random rng = new Random(20261219L);
        for (int i = 0; i < PLATFORM_QUERY_COUNT; i++) {
            Platform p = platList.get(i % platList.size());
            Position mid = p.getMidPosition();
            long dx = rng.nextInt(33) - 16;
            long dy = rng.nextInt(9) - 4;
            long dz = rng.nextInt(33) - 16;
            long rad = (i % 5 == 0) ? 5 : ((i % 3 == 0) ? 16 : 32);
            platQueries[i] = new long[]{mid.getX() + dx, mid.getY() + dy, mid.getZ() + dz, rad};
        }

        // Compute golden platform query results (exact InitClient.findClosePlatform logic)
        for (int i = 0; i < PLATFORM_QUERY_COUNT; i++) {
            Position q = new Position(platQueries[i][0], platQueries[i][1], platQueries[i][2]);
            long rad = platQueries[i][3];
            Platform best = null;
            double bestDist = Double.MAX_VALUE;
            for (Platform p : platList) {
                if (p.closeTo(q, rad)) {
                    double d = p.getApproximateClosestDistance(q, sim);
                    if (best == null || d < bestDist || (d == bestDist && p.getId() < best.getId())) {
                        best = p;
                        bestDist = d;
                    }
                }
            }
            if (best != null) {
                pqHit[i] = true;
                pqId[i] = best.getId();
                pqDist[i] = bestDist;
            }
        }
        System.out.println("[Java] Computed " + PLATFORM_QUERY_COUNT + " golden platform queries.");
        System.out.flush();

        // Build rail radius queries
        final long[][] railQueries = new long[RAIL_RADIUS_QUERY_COUNT][4]; // x, y, z, radius
        final int[] rqCount = new int[RAIL_RADIUS_QUERY_COUNT];
        for (int i = 0; i < RAIL_RADIUS_QUERY_COUNT; i++) {
            Platform p = platList.get((i * 7) % platList.size());
            Position mid = p.getMidPosition();
            long rad = (i % 2 == 0) ? 64 : 128;
            railQueries[i] = new long[]{mid.getX(), mid.getY(), mid.getZ(), rad};
            Position q = new Position(railQueries[i][0], railQueries[i][1], railQueries[i][2]);
            int cnt = 0;
            for (Rail r : railList) {
                if (r.closeTo(q, rad)) {
                    cnt++;
                }
            }
            rqCount[i] = cnt;
        }
        System.out.println("[Java] Computed " + RAIL_RADIUS_QUERY_COUNT + " golden rail-radius queries.");
        System.out.flush();

        // 4. Route pathfinding golden cases (diverse consecutive platform pairs across SUCCESSFUL depots)
        final List<Depot> depotList = new ArrayList<>(sim.depots);
        depotList.sort(Comparator.comparingLong(Depot::getId));

        final List<long[]> pathPairs = new ArrayList<>(); // depotId, startPid, endPid, cruisingAlt
        final Set<String> seenPairs = new HashSet<>();
        for (Depot depot : depotList) {
            if (depot.getLastGeneratedStatus() != Depot.GeneratedStatus.SUCCESSFUL) {
                continue;
            }
            if (depot.getTransportMode() != TransportMode.TRAIN && depot.getTransportMode() != TransportMode.BOAT) {
                continue;
            }
            List<Platform> seq = new ArrayList<>();
            long prevPid = 0;
            for (Route route : depot.routes) {
                for (RoutePlatformData rpd : route.getRoutePlatforms()) {
                    if (rpd.platform != null && rpd.platform.getId() != prevPid) {
                        seq.add(rpd.platform);
                        prevPid = rpd.platform.getId();
                    }
                }
            }
            int addedForDepot = 0;
            for (int i = 0; i + 1 < seq.size() && pathPairs.size() < PATHFIND_MAX_CASES && addedForDepot < 2; i++) {
                long sp = seq.get(i).getId();
                long ep = seq.get(i + 1).getId();
                String key = sp + ":" + ep;
                if (seenPairs.add(key)) {
                    pathPairs.add(new long[]{depot.getId(), sp, ep, depot.getCruisingAltitude()});
                    addedForDepot++;
                }
            }
            if (pathPairs.size() >= PATHFIND_MAX_CASES) {
                break;
            }
        }

        final boolean[] pfFound = new boolean[pathPairs.size()];
        final long[] pfTime = new long[pathPairs.size()];
        final List<List<String>> pfHexSeq = new ArrayList<>(pathPairs.size());

        int pfTimedOut = 0;
        for (int i = 0; i < pathPairs.size(); i++) {
            long[] pair = pathPairs.get(i);
            Platform ps = sim.platformIdMap.get(pair[1]);
            Platform pe = sim.platformIdMap.get(pair[2]);
            SidingPathFinder<Station, Platform, Station, Platform> spf = new SidingPathFinder<>(sim, ps, pe, 0);
            ObjectArrayList<PathData> res = null;
            int guard = 0;
            while (res == null && guard++ < PATHFIND_STEP_CAP) {
                res = (ObjectArrayList<PathData>) spfTickMethod.invoke(spf, pair[3]);
            }
            if (res == null) pfTimedOut++;
            List<String> hexes = new ArrayList<>();
            if (res != null && res.size() >= 2) {
                pfFound[i] = true;
                pfTime[i] = pfTotalTimeField.getLong(spf);
                for (PathData pd : res) {
                    hexes.add(pd.getHexId(false));
                }
            }
            pfHexSeq.add(hexes);
        }
        System.out.println("[Java] Computed " + pathPairs.size() + " golden route paths (timedOut=" + pfTimedOut + ").");
        System.out.flush();

        // 5. Differential simulation snapshot: fresh Simulator, exact SIM_DIFF_TICKS ticks of SIM_DIFF_DT_MS
        final Simulator diffSim = new Simulator("minecraft/overworld", new String[]{"minecraft/overworld"}, mtrRoot, false);
        final long diffSimNowMillis = System.currentTimeMillis();
        final long diffSimStartMillis = diffSim.getCurrentMillis();
        for (int t = 0; t < SIM_DIFF_TICKS; t++) {
            simTickMethod.invoke(diffSim, SIM_DIFF_DT_MS);
        }
        final List<String> vehSnapsJson = new ArrayList<>();
        final List<Siding> diffSidings = new ArrayList<>(diffSim.sidings);
        diffSidings.sort(Comparator.comparingLong(Siding::getId));
        for (Siding s : diffSidings) {
            ObjectArraySet<Vehicle> vs = (ObjectArraySet<Vehicle>) sidingVehiclesField.get(s);
            List<Vehicle> vlist = new ArrayList<>(vs);
            vlist.sort(Comparator.comparingLong(Vehicle::getId));
            for (Vehicle v : vlist) {
                double rp = vehProgressField.getDouble(v);
                double sp = vehSpeedField.getDouble(v);
                vehSnapsJson.add(String.format(Locale.ROOT,
                        "{\"siding_id\":%d,\"vehicle_id\":%d,\"rail_progress\":%.17g,\"speed\":%.17g,\"reversed\":%s,\"departure_index\":%d}",
                        s.getId(), v.getId(), rp, sp, v.getReversed() ? "true" : "false", v.getDepartureIndex()));
            }
        }

        System.out.println("[Java] Captured " + vehSnapsJson.size() + " vehicles after " + SIM_DIFF_TICKS + " diff ticks.");
        System.out.flush();

        // =====================================================================
        // 6. Timed Benchmarks (with JVM JIT warmup!)
        // =====================================================================
        double sink = 0.0;

        // 6a. RailMath evaluation benchmark
        for (Rail r : railList) {
            double len = r.railMath.getLength();
            for (int s = 0; s < RAIL_EVAL_SAMPLES; s++) {
                double d = len * s / (RAIL_EVAL_SAMPLES - 1.0);
                Vector p = r.railMath.getPosition(d, false);
                sink += p.x() + p.y() + p.z();
            }
        }
        final long tRm0 = System.nanoTime();
        for (int pass = 0; pass < RAIL_EVAL_PASSES; pass++) {
            for (Rail r : railList) {
                double len = r.railMath.getLength();
                double denom = RAIL_EVAL_SAMPLES - 1.0;
                for (int s = 0; s < RAIL_EVAL_SAMPLES; s++) {
                    double d = len * s / denom;
                    Vector p = r.railMath.getPosition(d, false);
                    sink += p.x() + p.y() + p.z();
                    Vector pr = r.railMath.getPosition(d, true);
                    sink += pr.x() + pr.y() + pr.z();
                }
            }
        }
        final double railEvalMs = (System.nanoTime() - tRm0) / 1e6;

        // 6b. Simulator tick benchmark (fresh simulator, warmup 50 ticks, timed 500 ticks)
        final Simulator benchSim = new Simulator("minecraft/overworld", new String[]{"minecraft/overworld"}, mtrRoot, false);
        for (int t = 0; t < SIM_BENCH_WARMUP_TICKS; t++) {
            simTickMethod.invoke(benchSim, SIM_BENCH_DT_MS);
        }
        final long tSim0 = System.nanoTime();
        for (int t = 0; t < SIM_BENCH_TICKS; t++) {
            simTickMethod.invoke(benchSim, SIM_BENCH_DT_MS);
        }
        final double simTicksMs = (System.nanoTime() - tSim0) / 1e6;

        // 6c. findClosePlatform benchmark (exact MTR O(N) stream/loop baseline)
        long pqSink = 0;
        for (int i = 0; i < PLATFORM_QUERY_COUNT; i++) {
            Position q = new Position(platQueries[i][0], platQueries[i][1], platQueries[i][2]);
            long rad = platQueries[i][3];
            Platform best = sim.platforms.stream()
                    .filter(p -> p.closeTo(q, rad))
                    .min(Comparator.comparingDouble(p -> p.getApproximateClosestDistance(q, sim)))
                    .orElse(null);
            if (best != null) pqSink += best.getId();
        }
        final long tPq0 = System.nanoTime();
        for (int pass = 0; pass < PLATFORM_QUERY_PASSES; pass++) {
            for (int i = 0; i < PLATFORM_QUERY_COUNT; i++) {
                Position q = new Position(platQueries[i][0], platQueries[i][1], platQueries[i][2]);
                long rad = platQueries[i][3];
                Platform best = sim.platforms.stream()
                        .filter(p -> p.closeTo(q, rad))
                        .min(Comparator.comparingDouble(p -> p.getApproximateClosestDistance(q, sim)))
                        .orElse(null);
                if (best != null) pqSink += best.getId();
            }
        }
        final double platformQueriesMs = (System.nanoTime() - tPq0) / 1e6;

        // 6d. findRailsInRadius benchmark (exact MTR O(N) scan baseline)
        long rqSink = 0;
        for (int i = 0; i < RAIL_RADIUS_QUERY_COUNT; i++) {
            Position q = new Position(railQueries[i][0], railQueries[i][1], railQueries[i][2]);
            double rad = railQueries[i][3];
            for (Rail r : sim.rails) {
                if (r.closeTo(q, rad)) rqSink++;
            }
        }
        final long tRq0 = System.nanoTime();
        for (int pass = 0; pass < RAIL_RADIUS_QUERY_PASSES; pass++) {
            for (int i = 0; i < RAIL_RADIUS_QUERY_COUNT; i++) {
                Position q = new Position(railQueries[i][0], railQueries[i][1], railQueries[i][2]);
                double rad = railQueries[i][3];
                for (Rail r : sim.rails) {
                    if (r.closeTo(q, rad)) rqSink++;
                }
            }
        }
        final double railRadiusQueriesMs = (System.nanoTime() - tRq0) / 1e6;

        // 6e. Route pathfinding benchmark (warmup already happened when generating golden)
        // First time ONLY the Java-solvable pairs (no 500k-step timeouts) for apples-to-apples per-query speed,
        // then time all pairs (including the 11 dense-hub pairs hitting the 500k-step cap).
        final List<long[]> solvablePairs = new ArrayList<>();
        for (int i = 0; i < pathPairs.size(); i++) {
            if (pfFound[i]) {
                solvablePairs.add(pathPairs.get(i));
            }
        }
        long pfSink = 0;
        // Extra warmup pass over solvable pairs to ensure C2 JIT compilation is hot
        for (long[] pair : solvablePairs) {
            Platform ps = sim.platformIdMap.get(pair[1]);
            Platform pe = sim.platformIdMap.get(pair[2]);
            SidingPathFinder<Station, Platform, Station, Platform> spf = new SidingPathFinder<>(sim, ps, pe, 0);
            ObjectArrayList<PathData> res = null;
            int guard = 0;
            while (res == null && guard++ < PATHFIND_STEP_CAP) {
                res = (ObjectArrayList<PathData>) spfTickMethod.invoke(spf, pair[3]);
            }
            if (res != null) pfSink += res.size();
        }
        final long tPfSolv0 = System.nanoTime();
        for (int pass = 0; pass < PATHFIND_PASSES; pass++) {
            for (long[] pair : solvablePairs) {
                Platform ps = sim.platformIdMap.get(pair[1]);
                Platform pe = sim.platformIdMap.get(pair[2]);
                SidingPathFinder<Station, Platform, Station, Platform> spf = new SidingPathFinder<>(sim, ps, pe, 0);
                ObjectArrayList<PathData> res = null;
                int guard = 0;
                while (res == null && guard++ < PATHFIND_STEP_CAP) {
                    res = (ObjectArrayList<PathData>) spfTickMethod.invoke(spf, pair[3]);
                }
                if (res != null) pfSink += res.size();
            }
        }
        final double pathfindSolvableMs = (System.nanoTime() - tPfSolv0) / 1e6;

        final long tPf0 = System.nanoTime();
        for (int pass = 0; pass < PATHFIND_PASSES; pass++) {
            for (long[] pair : pathPairs) {
                Platform ps = sim.platformIdMap.get(pair[1]);
                Platform pe = sim.platformIdMap.get(pair[2]);
                SidingPathFinder<Station, Platform, Station, Platform> spf = new SidingPathFinder<>(sim, ps, pe, 0);
                ObjectArrayList<PathData> res = null;
                int guard = 0;
                while (res == null && guard++ < PATHFIND_STEP_CAP) {
                    res = (ObjectArrayList<PathData>) spfTickMethod.invoke(spf, pair[3]);
                }
                if (res != null) pfSink += res.size();
            }
        }
        final double pathfindMs = (System.nanoTime() - tPf0) / 1e6;

        final Runtime rt = Runtime.getRuntime();
        final double usedHeapMb = (rt.totalMemory() - rt.freeMemory()) / (1024.0 * 1024.0);
        final double committedHeapMb = rt.totalMemory() / (1024.0 * 1024.0);

        System.out.printf(Locale.ROOT,
                "[Java] Bench: load=%.2fms | railEval=%.2fms | sim500=%.2fms | platQ=%.2fms | railRadQ=%.2fms | pathfindAll=%.2fms | pathfindSolvable(%d)=%.2fms | heap=%.1f/%.1f MiB (sink=%.1f,%d,%d,%d)%n",
                loadAndSyncMs, railEvalMs, simTicksMs, platformQueriesMs, railRadiusQueriesMs, pathfindMs,
                solvablePairs.size(), pathfindSolvableMs,
                usedHeapMb, committedHeapMb, sink, pqSink & 0xff, rqSink & 0xff, pfSink & 0xff);

        // 7. Write golden JSON
        try (BufferedWriter w = new BufferedWriter(new FileWriter(outJsonPath, StandardCharsets.UTF_8))) {
            w.write("{\n");
            w.write(String.format(Locale.ROOT,
                    "  \"world_counts\": {\"stations\":%d,\"platforms\":%d,\"rails\":%d,\"routes\":%d,\"depots\":%d,\"sidings\":%d,\"lifts\":%d,\"initial_vehicles\":%d},\n",
                    sim.stations.size(), sim.platforms.size(), sim.rails.size(), sim.routes.size(),
                    sim.depots.size(), sim.sidings.size(), sim.lifts.size(), initialVehicles));

            // RailMath golden for ALL rails (5 samples per rail: 0%, 25%, 50%, 75%, 100%, both fwd & rev = 10 points × 12,468 rails = 124,680 3D points!)
            w.write("  \"rail_math_cases\": [\n");
            final double[] fracs = {0.0, 0.25, 0.5, 0.75, 1.0};
            for (int i = 0; i < railList.size(); i++) {
                Rail r = railList.get(i);
                RailMath rm = r.railMath;
                double len = rm.getLength();
                w.write(String.format(Locale.ROOT,
                        "    {\"hex_id\":\"%s\",\"length\":%.17g,\"min_x\":%d,\"min_y\":%d,\"min_z\":%d,\"max_x\":%d,\"max_y\":%d,\"max_z\":%d,\"samples\":[",
                        r.getHexId(), len, rm.minX, rm.minY, rm.minZ, rm.maxX, rm.maxY, rm.maxZ));
                boolean firstS = true;
                for (double f : fracs) {
                    double tVal = len * f;
                    for (boolean rev : new boolean[]{false, true}) {
                        Vector v = rm.getPosition(tVal, rev);
                        if (!firstS) w.write(",");
                        firstS = false;
                        w.write(String.format(Locale.ROOT,
                                "{\"t\":%.17g,\"rev\":%s,\"x\":%.17g,\"y\":%.17g,\"z\":%.17g}",
                                tVal, rev ? "true" : "false", v.x(), v.y(), v.z()));
                    }
                }
                w.write(i + 1 < railList.size() ? "]},\n" : "]}\n");
            }
            w.write("  ],\n");

            w.write("  \"platform_queries\": [\n");
            for (int i = 0; i < PLATFORM_QUERY_COUNT; i++) {
                w.write(String.format(Locale.ROOT,
                        "    {\"x\":%d,\"y\":%d,\"z\":%d,\"radius\":%d,\"hit\":%s,\"platform_id\":%d,\"distance\":%.17g}%s\n",
                        platQueries[i][0], platQueries[i][1], platQueries[i][2], platQueries[i][3],
                        pqHit[i] ? "true" : "false", pqId[i], pqHit[i] ? pqDist[i] : 0.0,
                        i + 1 < PLATFORM_QUERY_COUNT ? "," : ""));
            }
            w.write("  ],\n");

            w.write("  \"rail_radius_queries\": [\n");
            for (int i = 0; i < RAIL_RADIUS_QUERY_COUNT; i++) {
                w.write(String.format(Locale.ROOT,
                        "    {\"x\":%d,\"y\":%d,\"z\":%d,\"radius\":%.1f,\"count\":%d}%s\n",
                        railQueries[i][0], railQueries[i][1], railQueries[i][2], (double) railQueries[i][3],
                        rqCount[i], i + 1 < RAIL_RADIUS_QUERY_COUNT ? "," : ""));
            }
            w.write("  ],\n");

            w.write("  \"route_path_cases\": [\n");
            for (int i = 0; i < pathPairs.size(); i++) {
                long[] pair = pathPairs.get(i);
                List<String> hexes = pfHexSeq.get(i);
                w.write(String.format(Locale.ROOT,
                        "    {\"depot_id\":%d,\"start_platform_id\":%d,\"end_platform_id\":%d,\"cruising_altitude\":%d,\"found\":%s,\"segment_count\":%d,\"total_time_ms\":%d,\"rail_hex_sequence\":[",
                        pair[0], pair[1], pair[2], pair[3], pfFound[i] ? "true" : "false", hexes.size(), pfTime[i]));
                for (int j = 0; j < hexes.size(); j++) {
                    if (j > 0) w.write(",");
                    w.write("\"" + hexes.get(j) + "\"");
                }
                w.write(i + 1 < pathPairs.size() ? "]},\n" : "]}\n");
            }
            w.write("  ],\n");

            w.write(String.format(Locale.ROOT, "  \"sim_now_millis\": %d,\n", diffSimNowMillis));
            w.write(String.format(Locale.ROOT, "  \"sim_start_millis\": %d,\n", diffSimStartMillis));
            w.write(String.format(Locale.ROOT, "  \"sim_tick_count\": %d,\n", SIM_DIFF_TICKS));
            w.write(String.format(Locale.ROOT, "  \"sim_tick_dt_ms\": %d,\n", SIM_DIFF_DT_MS));
            w.write("  \"sim_vehicles_after\": [\n");
            for (int i = 0; i < vehSnapsJson.size(); i++) {
                w.write("    " + vehSnapsJson.get(i) + (i + 1 < vehSnapsJson.size() ? ",\n" : "\n"));
            }
            w.write("  ],\n");

            w.write(String.format(Locale.ROOT,
                    "  \"bench_iterations\": {\"rail_eval_passes\":%d,\"rail_eval_samples_per_rail\":%d,\"sim_bench_ticks\":%d,\"sim_bench_dt_ms\":%d,\"platform_query_passes\":%d,\"rail_radius_query_passes\":%d,\"pathfind_passes\":%d},\n",
                    RAIL_EVAL_PASSES, RAIL_EVAL_SAMPLES, SIM_BENCH_TICKS, SIM_BENCH_DT_MS,
                    PLATFORM_QUERY_PASSES, RAIL_RADIUS_QUERY_PASSES, PATHFIND_PASSES));

            w.write(String.format(Locale.ROOT,
                    "  \"java_timings\": {\"load_and_sync_ms\":%.4f,\"rail_eval_ms\":%.4f,\"sim_ticks_ms\":%.4f,\"platform_queries_ms\":%.4f,\"rail_radius_queries_ms\":%.4f,\"pathfind_ms\":%.4f,\"pathfind_solvable_ms\":%.4f,\"pathfind_solvable_count\":%d,\"pathfind_timeout_count\":%d,\"peak_heap_mb\":%.2f}\n",
                    loadAndSyncMs, railEvalMs, simTicksMs, platformQueriesMs, railRadiusQueriesMs, pathfindMs,
                    pathfindSolvableMs, solvablePairs.size(), pfTimedOut, committedHeapMb));
            w.write("}\n");
        }
        System.out.println("[Java] Wrote golden output to " + outJsonPath);
    }
}
