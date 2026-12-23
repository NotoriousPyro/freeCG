interface Function { }
interface CallableFunction { }
interface Object { }
interface String {
  length: number;
  at(i: number): string; charAt(i: number): string; charCodeAt(i: number): number; codePointAt(i: number): number;
  concat(...s: string[]): string; endsWith(s: string): boolean; includes(s: string): boolean; startsWith(s: string): boolean;
  indexOf(s: string): number; lastIndexOf(s: string): number; localeCompare(s: string): number;
  match(r: RegExp | string): RegExpMatchArray | null; matchAll(r: RegExp): IterableIterator<RegExpExecArray>;
  normalize(f?: string): string; padEnd(n: number, s?: string): string; padStart(n: number, s?: string): string;
  repeat(n: number): string; replace(a: any, b: any): string; replaceAll(a: any, b: any): string; search(r: any): number;
  slice(a?: number, b?: number): string; split(s: any, n?: number): string[]; substring(a: number, b?: number): string;
  substr(a: number, b?: number): string; toLowerCase(): string; toUpperCase(): string; toLocaleLowerCase(): string; toLocaleUpperCase(): string;
  toString(): string; trim(): string; trimEnd(): string; trimStart(): string; valueOf(): string;
  __item: string;
  [i: number]: string;
}
interface Number { toFixed(n?: number): string; toString(n?: number): string; toLocaleString(): string; toPrecision(n?: number): string; valueOf(): number; }
interface Boolean { toString(): string; valueOf(): boolean; }
interface Symbol { description: string; toString(): string; }
interface RegExp { exec(s: string): RegExpExecArray | null; test(s: string): boolean; source: string; flags: string; lastIndex: number; global: boolean; }
interface RegExpMatchArray extends Array<string> { index: number; input: string; groups: { [k: string]: string }; }
interface RegExpExecArray extends Array<string> { index: number; input: string; groups: { [k: string]: string }; }
interface ArrayLike<T> { length: number; [i: number]: T; }
interface Iterable<T> { __item: T; }
interface AsyncIterable<T> { __later: T; }
interface AsyncIterableIterator<T> { __later: T; next(): Promise<IteratorResult<T>>; }
interface AsyncGenerator<T, R, N> { __later: T; next(v?: N): Promise<IteratorResult<T>>; }
interface IteratorResult<T> { value: T; done: boolean; }
interface Iterator<T> { __item: T; next(v?: any): IteratorResult<T>; }
interface IterableIterator<T> {
  __item: T; next(v?: any): IteratorResult<T>;
  map<U>(f: (value: T, index: number) => U): IterableIterator<U>;
  filter<S extends T>(f: (value: T, index: number) => value is S): IterableIterator<S>;
  filter(f: (value: T, index: number) => unknown): IterableIterator<T>;
  forEach(f: (value: T, index: number) => void): void;
  some(f: (value: T, index: number) => unknown): boolean; every(f: (value: T, index: number) => unknown): boolean;
  find(f: (value: T, index: number) => unknown): T | undefined; toArray(): T[];
}
type IteratorObject<T> = IterableIterator<T>;
type ArrayIterator<T> = IterableIterator<T>;
type MapIterator<T> = IterableIterator<T>;
type SetIterator<T> = IterableIterator<T>;
interface Generator<T, R, N> { __item: T; next(v?: N): IteratorResult<T>; }
interface Array<T> {
  __item: T;
  length: number;
  [i: number]: T;
  at(i: number): T | undefined;
  concat(...items: (T | T[])[]): T[];
  copyWithin(a: number, b: number, c?: number): this;
  entries(): IterableIterator<[number, T]>;
  every(f: (value: T, index: number, array: T[]) => unknown, self?: any): boolean;
  fill(value: T, a?: number, b?: number): this;
  filter<S extends T>(f: (value: T, index: number, array: T[]) => value is S, self?: any): S[];
  filter(f: (value: T, index: number, array: T[]) => unknown, self?: any): T[];
  find<S extends T>(f: (value: T, index: number, array: T[]) => value is S, self?: any): S | undefined;
  find(f: (value: T, index: number, array: T[]) => unknown, self?: any): T | undefined;
  findIndex(f: (value: T, index: number, array: T[]) => unknown, self?: any): number;
  findLast(f: (value: T, index: number, array: T[]) => unknown, self?: any): T | undefined;
  findLastIndex(f: (value: T, index: number, array: T[]) => unknown, self?: any): number;
  flat<U>(this: U[][], depth?: number): U[];
  flatMap<U>(f: (value: T, index: number, array: T[]) => U | U[], self?: any): U[];
  forEach(f: (value: T, index: number, array: T[]) => void, self?: any): void;
  includes(value: T, from?: number): boolean; indexOf(value: T, from?: number): number; lastIndexOf(value: T, from?: number): number;
  join(s?: string): string;
  keys(): IterableIterator<number>;
  map<U>(f: (value: T, index: number, array: T[]) => U, self?: any): U[];
  pop(): T | undefined;
  push(...items: T[]): number;
  reduce(f: (previous: T, value: T, index: number, array: T[]) => T): T;
  reduce<U>(f: (previous: U, value: T, index: number, array: T[]) => U, first: U): U;
  reduceRight(f: (previous: T, value: T, index: number, array: T[]) => T): T;
  reduceRight<U>(f: (previous: U, value: T, index: number, array: T[]) => U, first: U): U;
  reverse(): T[]; shift(): T | undefined; slice(a?: number, b?: number): T[];
  some(f: (value: T, index: number, array: T[]) => unknown, self?: any): boolean;
  sort(f?: (a: T, b: T) => number): this;
  splice(a: number, b?: number, ...items: T[]): T[];
  toReversed(): T[]; toSorted(f?: (a: T, b: T) => number): T[]; toSpliced(a: number, b?: number, ...items: T[]): T[];
  toString(): string; unshift(...items: T[]): number; values(): IterableIterator<T>; with(i: number, value: T): T[];
}
interface Map<K, V> {
  __item: [K, V];
  size: number; clear(): void; delete(key: K): boolean;
  entries(): IterableIterator<[K, V]>;
  forEach(f: (value: V, key: K, map: Map<K, V>) => void, self?: any): void;
  get(key: K): V | undefined; has(key: K): boolean; keys(): IterableIterator<K>; set(key: K, value: V): this; values(): IterableIterator<V>;
}
interface Set<T> {
  __item: T;
  size: number; add(value: T): this; clear(): void; delete(value: T): boolean;
  entries(): IterableIterator<[T, T]>; forEach(f: (value: T, key: T, set: Set<T>) => void, self?: any): void;
  has(value: T): boolean; keys(): IterableIterator<T>; values(): IterableIterator<T>;
  union<U>(other: Set<U>): Set<T | U>; intersection<U>(other: Set<U>): Set<T>; difference<U>(other: Set<U>): Set<T>;
}
type ReadonlyMap<K, V> = Map<K, V>;
type ReadonlySet<T> = Set<T>;
type ReadonlyArray<T> = Array<T>;
type ConcatArray<T> = Array<T>;
interface WeakMap<K, V> { delete(key: K): boolean; get(key: K): V | undefined; has(key: K): boolean; set(key: K, value: V): this; }
interface WeakSet<T> { add(value: T): this; delete(value: T): boolean; has(value: T): boolean; }
interface WeakRef<T> { deref(): T | undefined; }
declare const WeakRef: { new <T>(value: T): WeakRef<T>; };
declare const Map: { new <K, V>(items?: Iterable<[K, V]> | null): Map<K, V>; };
declare const Set: { new <T>(items?: Iterable<T> | null): Set<T>; };
declare const WeakMap: { new <K, V>(items?: Iterable<[K, V]> | null): WeakMap<K, V>; };
declare const WeakSet: { new <T>(items?: Iterable<T> | null): WeakSet<T>; };
declare const Array: {
  new <T>(...items: T[]): T[]; <T>(...items: T[]): T[];
  from<T>(items: Iterable<T> | ArrayLike<T>): T[];
  from<T, U>(items: Iterable<T> | ArrayLike<T>, f: (value: T, index: number) => U, self?: any): U[];
  of<T>(...items: T[]): T[];
  isArray(value: any): boolean;
};
interface PromiseLike<T> { then(f?: any, g?: any): any; __value: T; }
interface Promise<T> {
  __value: T;
  then<U>(f: (value: T) => U | PromiseLike<U>, g?: (reason: any) => any): Promise<U>;
  catch<U>(f?: (reason: any) => U | PromiseLike<U>): Promise<T | U>;
  finally(f?: () => void): Promise<T>;
}
declare const Promise: {
  new <T>(f: (resolve: (value: T | PromiseLike<T>) => void, reject: (reason?: any) => void) => void): Promise<T>;
  resolve<T>(value: T | PromiseLike<T>): Promise<T>; resolve(): Promise<void>;
  reject<T>(reason?: any): Promise<T>;
  race<T>(items: Iterable<T | PromiseLike<T>>): Promise<T>;
  any<T>(items: Iterable<T | PromiseLike<T>>): Promise<T>;
};
type Record<K, V> = { [P in K]: V };
interface Error { name: string; message: string; stack: string; cause: any; }
interface Date { getTime(): number; toISOString(): string; toString(): string; toJSON(): string; valueOf(): number; }
interface ProxyHandler<T> { get(target: T, key: string, receiver: any): any; set(target: T, key: string, value: any, receiver: any): boolean; has(target: T, key: string): boolean; }
declare const Proxy: { new <T>(target: T, handler: ProxyHandler<T>): T; };
declare const Object: {
  assign<T, U>(target: T, source: U): T & U;
  assign<T, U, V>(target: T, a: U, b: V): T & U & V;
  freeze<T>(value: T): T; seal<T>(value: T): T;
  keys(value: any): string[];
  values<T>(value: { [k: string]: T } | ArrayLike<T>): T[];
  entries<T>(value: { [k: string]: T } | ArrayLike<T>): [string, T][];
  fromEntries<T>(items: Iterable<[any, T]>): { [k: string]: T };
};
declare function structuredClone<T>(value: T): T;
declare module 'react' {
  export interface RefObject<T> { current: T; }
  export type MutableRefObject<T> = RefObject<T>;
  export type Ref<T> = RefObject<T> | ((value: T | null) => void) | null;
  export type SetStateAction<S> = S | ((previous: S) => S);
  export type Dispatch<A> = (value: A) => void;
  export type PropsWithChildren<P> = P;
  export interface FunctionComponent<P> { (props: P): any; displayName: string; }
  export type FC<P> = FunctionComponent<P>;
  export type VFC<P> = FunctionComponent<P>;
  export type ComponentType<P> = FunctionComponent<P>;
  export interface Context<T> { Provider: FunctionComponent<{ value: T; children?: any }>; displayName: string; }
  export class Component<P, S> {
    constructor(props: P);
    props: P; state: S; context: any; refs: any;
    setState(state: any, done?: () => void): void; forceUpdate(done?: () => void): void;
    componentDidMount(): void; componentWillUnmount(): void; render(): any;
  }
  export class PureComponent<P, S> extends Component<P, S> { }
  export function useState<S>(first: S | (() => S)): [S, Dispatch<SetStateAction<S>>];
  export function useState<S>(): [S | undefined, Dispatch<SetStateAction<S | undefined>>];
  export function useReducer<S, A>(f: (state: S, action: A) => S, first: S): [S, Dispatch<A>];
  export function useRef<T>(first: T | null): RefObject<T>;
  export function useRef<T>(): RefObject<T | undefined>;
  export function useMemo<T>(f: () => T, list?: any): T;
  export function useCallback<T>(f: T, list?: any): T;
  export function useContext<T>(context: Context<T>): T;
  export function useDeferredValue<T>(value: T): T;
  export function useSyncExternalStore<T>(on: any, get: () => T, first?: () => T): T;
  export function createContext<T>(first: T): Context<T>;
  export function memo<P>(component: (props: P) => any, same?: (a: P, b: P) => boolean): FunctionComponent<P>;
  export function forwardRef<T, P>(render: (props: P, ref: Ref<T>) => any): FunctionComponent<P & { ref?: Ref<T> }>;
  export function createRef<T>(): RefObject<T>;
}
