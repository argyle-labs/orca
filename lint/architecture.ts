import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, realpathSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { takeValue } from "./parse.ts";

type DependencyKind = "normal" | "dev" | "build";

interface CargoDependency {
  name: string;
  kind: DependencyKind | null;
  rename?: string | null;
  features?: string[];
}

export interface CargoPackage {
  name: string;
  dependencies: CargoDependency[];
  features?: Record<string, string[]>;
}

interface CargoMetadata {
  packages: CargoPackage[];
}

export interface RestrictedFeature {
  crate: string;
  feature: string;
  allowed: string[];
}

interface ArchitectureRules {
  plugins: string[];
  seams: string[];
  layers: string[][];
  restrictedFeatures: RestrictedFeature[];
}

interface Edge {
  from: string;
  to: string;
  kind: DependencyKind;
}

interface Options {
  rulesPath: string;
  baselinePath: string;
  update: boolean;
}

const RULES_DIR = join(dirname(fileURLToPath(import.meta.url)), "rules");
const ORCA_CRATE_PREFIX = "orca-";

function parseOptions(argv: string[]): Options {
  const options: Options = {
    rulesPath: join(RULES_DIR, "architecture.json"),
    baselinePath: ".config/lint/architecture.baseline",
    update: false,
  };
  const args = argv.values();
  for (const flag of args) {
    if (flag === "--update") options.update = true;
    else if (flag === "--rules") options.rulesPath = takeValue(args, flag);
    else if (flag === "--baseline") options.baselinePath = takeValue(args, flag);
    else throw new Error(`unknown argument: ${flag}`);
  }
  return options;
}

function readMetadata(): CargoMetadata {
  const stdout = execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], {
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });
  return JSON.parse(stdout) as CargoMetadata;
}

function edgesOf(metadata: CargoMetadata): Edge[] {
  return metadata.packages.flatMap((pkg) =>
    pkg.dependencies.map((dep) => ({ from: pkg.name, to: dep.name, kind: dep.kind ?? "normal" })),
  );
}

function layerIndex(rules: ArchitectureRules): Map<string, number> {
  const index = new Map<string, number>();
  rules.layers.forEach((crates, layer) => {
    for (const name of crates) index.set(name, layer);
  });
  return index;
}

function layerViolations(edges: Edge[], layers: Map<string, number>, workspace: Set<string>): string[] {
  return edges
    .filter((edge) => edge.kind !== "dev" && workspace.has(edge.to))
    .filter((edge) => {
      const from = layers.get(edge.from);
      const to = layers.get(edge.to);
      return from !== undefined && to !== undefined && to >= from;
    })
    .map((edge) => `layer ${edge.from} -> ${edge.to}`);
}

function isOrcaRepo(): boolean {
  const repoRoot = execFileSync("git", ["rev-parse", "--show-toplevel"], { encoding: "utf8" }).trim();
  return realpathSync(repoRoot) === realpathSync(resolve(dirname(fileURLToPath(import.meta.url)), ".."));
}

function unlayeredCrates(workspace: Set<string>, layers: Map<string, number>, plugins: Set<string>): string[] {
  if (!isOrcaRepo()) return [];
  return [...workspace]
    .filter((name) => !layers.has(name) && !plugins.has(name))
    .map((name) => `unlayered ${name}`);
}

function seamViolations(edges: Edge[], layers: Map<string, number>, seams: Set<string>, workspace: Set<string>): string[] {
  return edges
    .filter((edge) => !layers.has(edge.from) && workspace.has(edge.from))
    .filter((edge) => edge.to.startsWith(ORCA_CRATE_PREFIX) && !seams.has(edge.to))
    .map((edge) => `seam ${edge.from} -> ${edge.to}`);
}

function tarjanIndex(map: Map<string, number>, key: string): number {
  const value = map.get(key);
  if (value === undefined) throw new Error(`missing tarjan index for ${key}`);
  return value;
}

function stronglyConnected(graph: Map<string, string[]>, nodes: string[]): string[][] {
  const index = new Map<string, number>();
  const lowLink = new Map<string, number>();
  const onStack = new Set<string>();
  const stack: string[] = [];
  const components: string[][] = [];
  let counter = 0;
  const indexOf = (node: string): number => tarjanIndex(index, node);
  const lowOf = (node: string): number => tarjanIndex(lowLink, node);
  const connect = (node: string): void => {
    index.set(node, counter);
    lowLink.set(node, counter);
    counter += 1;
    stack.push(node);
    onStack.add(node);
    for (const next of graph.get(node) ?? []) {
      if (!index.has(next)) {
        connect(next);
        lowLink.set(node, Math.min(lowOf(node), lowOf(next)));
      } else if (onStack.has(next)) {
        lowLink.set(node, Math.min(lowOf(node), indexOf(next)));
      }
    }
    if (lowOf(node) !== indexOf(node)) return;
    const component: string[] = [];
    let member: string;
    do {
      const popped = stack.pop();
      if (popped === undefined) throw new Error(`tarjan stack emptied before ${node}`);
      member = popped;
      onStack.delete(member);
      component.push(member);
    } while (member !== node);
    components.push(component);
  };
  for (const node of nodes) if (!index.has(node)) connect(node);
  return components;
}

function cycleViolations(edges: Edge[], workspace: Set<string>): string[] {
  const graph = new Map<string, string[]>();
  for (const edge of edges) {
    if (edge.kind === "dev" || !workspace.has(edge.to) || edge.from === edge.to) continue;
    graph.set(edge.from, [...(graph.get(edge.from) ?? []), edge.to].sort());
  }
  return stronglyConnected(graph, [...workspace].sort())
    .filter((component) => component.length > 1)
    .map((component) => `cycle ${component.sort().join(" ")}`);
}

function enablesFeature(pkg: CargoPackage, restricted: RestrictedFeature): boolean {
  return pkg.dependencies
    .filter((dep) => dep.name === restricted.crate)
    .some((dep) => {
      const local = dep.rename ?? dep.name;
      const named = [`${local}/${restricted.feature}`, `${local}?/${restricted.feature}`];
      return (
        (dep.features ?? []).includes(restricted.feature) ||
        Object.values(pkg.features ?? {}).some((enables) => enables.some((entry) => named.includes(entry)))
      );
    });
}

export function restrictedFeatureViolations(packages: CargoPackage[], restricted: RestrictedFeature[]): string[] {
  return restricted.flatMap((rule) =>
    packages
      .filter((pkg) => !rule.allowed.includes(pkg.name) && enablesFeature(pkg, rule))
      .map((pkg) => `feature ${pkg.name} -> ${rule.crate}/${rule.feature}`),
  );
}

function readBaseline(path: string): Set<string> {
  if (!existsSync(path)) return new Set();
  return new Set(readFileSync(path, "utf8").split("\n").filter((line) => line.length > 0));
}

function main(): number {
  const options = parseOptions(process.argv.slice(2));
  const rules = JSON.parse(readFileSync(options.rulesPath, "utf8")) as ArchitectureRules;
  const metadata = readMetadata();
  const workspace = new Set(metadata.packages.map((pkg) => pkg.name));
  const layers = layerIndex(rules);
  const seams = new Set(rules.seams);
  const edges = edgesOf(metadata);
  const plugins = new Set(rules.plugins);

  const findings = [
    ...unlayeredCrates(workspace, layers, plugins),
    ...layerViolations(edges, layers, workspace),
    ...seamViolations(edges, layers, seams, workspace),
    ...cycleViolations(edges, workspace),
    ...restrictedFeatureViolations(metadata.packages, rules.restrictedFeatures),
  ];
  const current = [...new Set(findings)].sort();

  if (options.update) {
    mkdirSync(dirname(options.baselinePath), { recursive: true });
    writeFileSync(options.baselinePath, current.length > 0 ? `${current.join("\n")}\n` : "");
    console.log(`architecture: baseline written with ${current.length} entries`);
    return 0;
  }

  const baseline = readBaseline(options.baselinePath);
  const added = current.filter((finding) => !baseline.has(finding));
  const fixed = [...baseline].filter((finding) => !current.includes(finding));
  for (const finding of added) console.error(`architecture: new violation: ${finding}`);
  for (const finding of fixed) console.error(`architecture: fixed, remove from ${options.baselinePath}: ${finding}`);
  if (added.length > 0 || fixed.length > 0) return 1;
  console.log(`architecture: ok (${current.length} baselined)`);
  return 0;
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = main();
}
