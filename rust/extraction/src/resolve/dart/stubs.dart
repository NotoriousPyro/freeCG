// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Shapes of common SDK types, so that expressions keep their type.
// Nothing links here.

abstract class Object { int get hashCode; Type get runtimeType; String toString(); bool noSuchMethod(Invocation i); Object(); }
abstract class Type {}
abstract class Symbol {}
abstract class Function { static Object apply(Function f, List l, [Map m]); }
abstract class Record {}
abstract class Invocation {}
abstract class Enum { int get index; String get name; }
abstract class Comparable<T> { int compareTo(T o); static int compare(Comparable a, Comparable b); }
abstract class Pattern { Iterable<Match> allMatches(String s, [int i]); Match matchAsPrefix(String s, [int i]); }
abstract class Match { String group(int i); int get start; int get end; int get groupCount; String operator [](int i); String get input; List<String> groups(List<int> l); Pattern get pattern; }
abstract class RegExpMatch extends Match { String namedGroup(String s); Iterable<String> get groupNames; }
abstract class RegExp extends Pattern { RegExp(String s, {bool multiLine, bool caseSensitive, bool unicode, bool dotAll}); Iterable<RegExpMatch> allMatches(String s, [int i]); RegExpMatch firstMatch(String s); bool hasMatch(String s); String stringMatch(String s); String get pattern; static String escape(String s); }
abstract class num extends Comparable<num> { num operator +(num o); num operator -(num o); num operator *(num o); double operator /(num o); int operator ~/(num o); num operator %(num o); num abs(); int round(); int floor(); int ceil(); int truncate(); double roundToDouble(); double floorToDouble(); double ceilToDouble(); num clamp(num a, num b); int toInt(); double toDouble(); String toStringAsFixed(int i); String toStringAsPrecision(int i); String toStringAsExponential([int i]); num remainder(num o); bool get isNaN; bool get isNegative; bool get isInfinite; bool get isFinite; num get sign; static num parse(String s); static num tryParse(String s); }
abstract class int extends num { int operator +(int o); double operator +(double o); int operator -(int o); double operator -(double o); int operator *(int o); double operator *(double o); int operator %(int o); int operator &(int o); int operator |(int o); int operator ^(int o); int operator <<(int o); int operator >>(int o); int abs(); bool get isEven; bool get isOdd; int get bitLength; int gcd(int o); int pow(int o); String toRadixString(int r); int toUnsigned(int i); int toSigned(int i); int modPow(int a, int b); int get sign; static int parse(String s, {int radix}); static int tryParse(String s, {int radix}); }
abstract class double extends num { double operator +(num o); double operator -(num o); double operator *(num o); double operator %(num o); double abs(); double get sign; static double infinity; static double nan; static double maxFinite; static double negativeInfinity; static double minPositive; static double parse(String s); static double tryParse(String s); }
abstract class bool { bool operator &(bool o); bool operator |(bool o); bool operator ^(bool o); static bool fromEnvironment(String s, {bool defaultValue}); static bool parse(String s); static bool tryParse(String s); }
abstract class String extends Comparable<String> implements Pattern { int get length; bool get isEmpty; bool get isNotEmpty; String operator [](int i); String operator +(String s); String operator *(int i); List<int> get codeUnits; Runes get runes; int codeUnitAt(int i); String substring(int a, [int b]); int indexOf(Pattern p, [int i]); int lastIndexOf(Pattern p, [int i]); bool contains(Pattern p, [int i]); bool startsWith(Pattern p, [int i]); bool endsWith(String s); List<String> split(Pattern p); String replaceAll(Pattern p, String s); String replaceFirst(Pattern p, String s, [int i]); String replaceRange(int a, int b, String s); String replaceAllMapped(Pattern p, String Function(Match m) f); String replaceFirstMapped(Pattern p, String Function(Match m) f, [int i]); String splitMapJoin(Pattern p, {String Function(Match m) onMatch, String Function(String s) onNonMatch}); String trim(); String trimLeft(); String trimRight(); String padLeft(int i, [String s]); String padRight(int i, [String s]); String toLowerCase(); String toUpperCase(); static String fromCharCode(int i); static String fromCharCodes(Iterable<int> l, [int a, int b]); static String fromEnvironment(String s, {String defaultValue}); }
abstract class Runes extends Iterable<int> {}
abstract class StringSink { void write(Object o); void writeln([Object o]); void writeAll(Iterable l, [String s]); void writeCharCode(int i); }
abstract class StringBuffer implements StringSink { StringBuffer([Object o]); int get length; bool get isEmpty; bool get isNotEmpty; void clear(); }
abstract class Iterator<E> { E get current; bool moveNext(); }
abstract class Iterable<E> {
  Iterator<E> get iterator; int get length; bool get isEmpty; bool get isNotEmpty; E get first; E get last; E get single;
  Iterable<T> map<T>(T Function(E e) f); Iterable<E> where(bool Function(E e) f); Iterable<T> whereType<T>(); Iterable<T> expand<T>(Iterable<T> Function(E e) f);
  bool contains(Object o); void forEach(void Function(E e) f); E reduce(E Function(E a, E b) f); T fold<T>(T t, T Function(T a, E b) f); bool every(bool Function(E e) f); bool any(bool Function(E e) f); String join([String s]);
  List<E> toList({bool growable}); Set<E> toSet(); Iterable<E> take(int i); Iterable<E> skip(int i); Iterable<E> takeWhile(bool Function(E e) f); Iterable<E> skipWhile(bool Function(E e) f); Iterable<E> followedBy(Iterable<E> l); Iterable<T> cast<T>();
  E firstWhere(bool Function(E e) f, {E Function() orElse}); E lastWhere(bool Function(E e) f, {E Function() orElse}); E singleWhere(bool Function(E e) f, {E Function() orElse}); E elementAt(int i); Iterable(); static Iterable<T> generate<T>(int i, [T Function(int i) f]); static Iterable<T> empty<T>();

}
abstract class List<E> extends Iterable<E> { E operator [](int i); List<E> operator +(List<E> o); int length; void add(E e); void addAll(Iterable<E> l); void insert(int i, E e); void insertAll(int i, Iterable<E> l); bool remove(Object o); E removeAt(int i); E removeLast(); void removeWhere(bool Function(E e) f); void retainWhere(bool Function(E e) f); void removeRange(int a, int b); void clear(); void sort([int Function(E a, E b) f]); void shuffle([Random r]); int indexOf(E e, [int i]); int lastIndexOf(E e, [int i]); int indexWhere(bool Function(E e) f, [int i]); int lastIndexWhere(bool Function(E e) f, [int i]); List<E> sublist(int a, [int b]); Iterable<E> getRange(int a, int b); void setRange(int a, int b, Iterable<E> l, [int i]); void setAll(int i, Iterable<E> l); void fillRange(int a, int b, [E e]); void replaceRange(int a, int b, Iterable<E> l); Iterable<E> get reversed; Map<int, E> asMap(); List<T> cast<T>(); static List<T> filled<T>(int i, T e, {bool growable}); static List<T> generate<T>(int i, T Function(int i) f, {bool growable}); static List<T> from<T>(Iterable<T> l, {bool growable}); static List<T> of<T>(Iterable<T> l, {bool growable}); static List<T> unmodifiable<T>(Iterable<T> l); static List<T> empty<T>({bool growable}); }
abstract class Set<E> extends Iterable<E> { bool add(E e); void addAll(Iterable<E> l); bool remove(Object o); void removeAll(Iterable<Object> l); void removeWhere(bool Function(E e) f); void retainWhere(bool Function(E e) f); void retainAll(Iterable<Object> l); void clear(); bool containsAll(Iterable<Object> l); Set<E> union(Set<E> s); Set<E> intersection(Set<Object> s); Set<E> difference(Set<Object> s); E lookup(Object o); Set<T> cast<T>(); static Set<T> from<T>(Iterable<T> l); static Set<T> of<T>(Iterable<T> l); static Set<T> identity<T>(); static Set<T> unmodifiable<T>(Iterable<T> l); }
abstract class LinkedHashSet<E> extends Set<E> {}
abstract class HashSet<E> extends Set<E> {}
abstract class SplayTreeSet<E> extends Set<E> {}
abstract class Queue<E> extends Iterable<E> { void add(E e); void addLast(E e); void addFirst(E e); void addAll(Iterable<E> l); E removeFirst(); E removeLast(); void clear(); bool remove(Object o); }
abstract class ListQueue<E> extends Queue<E> {}
abstract class MapEntry<K, V> { MapEntry(K k, V v); K get key; V get value; }
abstract class Map<K, V> { V operator [](Object o); int get length; bool get isEmpty; bool get isNotEmpty; Iterable<K> get keys; Iterable<V> get values; Iterable<MapEntry<K, V>> get entries; bool containsKey(Object o); bool containsValue(Object o); V putIfAbsent(K k, V Function() f); V update(K k, V Function(V v) f, {V Function() ifAbsent}); void updateAll(V Function(K k, V v) f); void addAll(Map<K, V> m); void addEntries(Iterable<MapEntry<K, V>> l); V remove(Object o); void removeWhere(bool Function(K k, V v) f); void clear(); void forEach(void Function(K k, V v) f); Map<A, B> map<A, B>(MapEntry<A, B> Function(K k, V v) f); Map<A, B> cast<A, B>(); static Map<A, B> from<A, B>(Map<A, B> m); static Map<A, B> of<A, B>(Map<A, B> m); static Map<A, B> fromEntries<A, B>(Iterable<MapEntry<A, B>> l); static Map<A, B> fromIterable<A, B>(Iterable l, {A Function(Object o) key, B Function(Object o) value}); static Map<A, B> fromIterables<A, B>(Iterable<A> a, Iterable<B> b); static Map<A, B> unmodifiable<A, B>(Map<A, B> m); static Map<A, B> identity<A, B>(); }
abstract class LinkedHashMap<K, V> extends Map<K, V> { LinkedHashMap({Function equals, Function hashCode, Function isValidKey}); }
abstract class HashMap<K, V> extends Map<K, V> { HashMap({Function equals, Function hashCode, Function isValidKey}); }
abstract class SplayTreeMap<K, V> extends Map<K, V> { SplayTreeMap([Function f, Function g]); K firstKey(); K lastKey(); }
abstract class UnmodifiableListView<E> extends List<E> { UnmodifiableListView(Iterable<E> l); }
abstract class UnmodifiableMapView<K, V> extends Map<K, V> { UnmodifiableMapView(Map<K, V> m); }
abstract class UnmodifiableSetView<E> extends Set<E> { UnmodifiableSetView(Set<E> m); }
abstract class MapBase<K, V> extends Map<K, V> {}
abstract class MapMixin<K, V> extends Map<K, V> {}
abstract class MapView<K, V> extends Map<K, V> { MapView(Map<K, V> m); }
abstract class ListBase<E> extends List<E> {}
abstract class ListMixin<E> extends List<E> {}
abstract class SetBase<E> extends Set<E> {}
abstract class SetMixin<E> extends Set<E> {}
abstract class IterableBase<E> extends Iterable<E> {}
abstract class IterableMixin<E> extends Iterable<E> {}
abstract class Duration extends Comparable<Duration> { Duration({int days, int hours, int minutes, int seconds, int milliseconds, int microseconds}); static Duration zero; int get inDays; int get inHours; int get inMinutes; int get inSeconds; int get inMilliseconds; int get inMicroseconds; Duration operator +(Duration o); Duration operator -(Duration o); Duration operator *(num o); Duration operator ~/(int o); Duration abs(); bool get isNegative; }
abstract class DateTime extends Comparable<DateTime> { DateTime(int a, [int b, int c, int d, int e, int f, int g, int h]); static DateTime now(); static DateTime utc(int a, [int b, int c, int d, int e, int f, int g, int h]); static DateTime parse(String s); static DateTime tryParse(String s); static DateTime fromMillisecondsSinceEpoch(int i, {bool isUtc}); static DateTime fromMicrosecondsSinceEpoch(int i, {bool isUtc}); int get year; int get month; int get day; int get hour; int get minute; int get second; int get millisecond; int get microsecond; int get weekday; int get millisecondsSinceEpoch; int get microsecondsSinceEpoch; bool get isUtc; String get timeZoneName; Duration get timeZoneOffset; DateTime add(Duration d); DateTime subtract(Duration d); Duration difference(DateTime d); bool isAfter(DateTime d); bool isBefore(DateTime d); bool isAtSameMomentAs(DateTime d); DateTime toUtc(); DateTime toLocal(); String toIso8601String(); DateTime copyWith({int year}); }
abstract class Stopwatch { Stopwatch(); void start(); void stop(); void reset(); Duration get elapsed; int get elapsedMilliseconds; int get elapsedMicroseconds; int get elapsedTicks; bool get isRunning; }
abstract class Uri { static Uri parse(String s, [int a, int b]); static Uri tryParse(String s, [int a, int b]); static Uri http(String a, [String b, Map<String, Object> m]); static Uri https(String a, [String b, Map<String, Object> m]); static Uri file(String s, {bool windows}); static Uri directory(String s, {bool windows}); static Uri dataFromString(String s); static Uri dataFromBytes(List<int> l); static Uri get base; static String encodeComponent(String s); static String decodeComponent(String s); static String encodeQueryComponent(String s, {Encoding encoding}); static String decodeQueryComponent(String s, {Encoding encoding}); static String encodeFull(String s); static String decodeFull(String s); static Map<String, String> splitQueryString(String s, {Encoding encoding}); Uri({String scheme, String userInfo, String host, int port, String path, Iterable<String> pathSegments, String query, Map<String, Object> queryParameters, String fragment}); String get scheme; String get authority; String get userInfo; String get host; int get port; String get path; String get query; String get fragment; List<String> get pathSegments; Map<String, String> get queryParameters; Map<String, List<String>> get queryParametersAll; bool get isAbsolute; bool get hasScheme; bool get hasAuthority; bool get hasPort; bool get hasQuery; bool get hasFragment; bool get hasEmptyPath; bool get hasAbsolutePath; String get origin; UriData get data; Uri resolve(String s); Uri resolveUri(Uri u); Uri replace({String scheme, String userInfo, String host, int port, String path, Iterable<String> pathSegments, String query, Map<String, Object> queryParameters, String fragment}); Uri removeFragment(); Uri normalizePath(); bool isScheme(String s); String toFilePath({bool windows}); }
abstract class UriData { Uint8List contentAsBytes(); String contentAsString({Encoding encoding}); String get mimeType; }
abstract class BigInt extends Comparable<BigInt> { static BigInt from(num n); static BigInt parse(String s, {int radix}); static BigInt get zero; static BigInt get one; int toInt(); }
abstract class Exception { Exception([Object o]); }
abstract class Error { StackTrace get stackTrace; static Object throwWithStackTrace(Object o, StackTrace s); static String safeToString(Object o); }
abstract class StateError extends Error { StateError(String s); String get message; }
abstract class ArgumentError extends Error { ArgumentError([Object o, String s]); static ArgumentError value(Object o, [String a, Object b]); static ArgumentError notNull([String s]); static T checkNotNull<T>(T t, [String s]); Object get message; String get name; }
abstract class RangeError extends ArgumentError { RangeError(Object o); static RangeError range(num a, int b, int c, [String s, String t]); static RangeError value(num a, [String s, String t]); static RangeError index(int i, Object o, [String s, String t, int l]); static int checkValidRange(int a, int b, int c, [String s, String t, String u]); static int checkValueInInterval(int a, int b, int c, [String s, String t]); static int checkNotNegative(int a, [String s, String t]); }
abstract class UnsupportedError extends Error { UnsupportedError(String s); String get message; }
abstract class UnimplementedError extends Error { UnimplementedError([String s]); String get message; }
abstract class ConcurrentModificationError extends Error {}
abstract class TypeError extends Error {}
abstract class AssertionError extends Error { AssertionError([Object o]); Object get message; }
abstract class FormatException implements Exception { FormatException([String s, Object o, int i]); String get message; Object get source; int get offset; }
abstract class StackTrace { static StackTrace get current; static StackTrace empty; static StackTrace fromString(String s); }
abstract class Expando<T> { Expando([String s]); T operator [](Object o); }
abstract class WeakReference<T> { T get target; }
abstract class Finalizer<T> {}
abstract class Sink<T> { void add(T t); void close(); }
void print(Object o) {}
bool identical(Object a, Object b) {}
int identityHashCode(Object a) {}
abstract class Future<T> { Future(T Function() f); Future<R> then<R>(R Function(T t) f, {Function onError}); Future<T> catchError(Function f, {bool Function(Object o) test}); Future<T> whenComplete(Object Function() f); Future<T> timeout(Duration d, {T Function() onTimeout}); Stream<T> asStream(); void ignore(); static Future<R> value<R>([R r]); static Future<R> error<R>(Object o, [StackTrace s]); static Future<R> delayed<R>(Duration d, [R Function() f]); static Future<R> sync<R>(R Function() f); static Future<R> microtask<R>(R Function() f); static Future<List<R>> wait<R>(Iterable<Future<R>> l, {bool eagerError}); static Future<R> any<R>(Iterable<Future<R>> l); static Future forEach<R>(Iterable<R> l, Object Function(R r) f); static Future doWhile(Object Function() f); Future<T> onError(Function f, {Function test}); }
abstract class FutureOr<T> {}
abstract class Completer<T> { Completer(); static Completer<R> sync<R>(); Future<T> get future; void complete([T t]); void completeError(Object o, [StackTrace s]); bool get isCompleted; }
abstract class Stream<T> { StreamSubscription<T> listen(void Function(T t) f, {Function onError, void Function() onDone, bool cancelOnError}); Stream<R> map<R>(R Function(T t) f); Stream<T> where(bool Function(T t) f); Stream<R> asyncMap<R>(Object Function(T t) f); Stream<R> asyncExpand<R>(Stream<R> Function(T t) f); Stream<R> expand<R>(Iterable<R> Function(T t) f); Stream<R> transform<R>(StreamTransformer<T, R> t); Future pipe(StreamConsumer<T> c); Future<List<T>> toList(); Future<Set<T>> toSet(); Future<T> get first; Future<T> get last; Future<T> get single; Future<int> get length; Future<bool> get isEmpty; Future<bool> contains(Object o); Future forEach(void Function(T t) f); Future<String> join([String s]); Future<bool> any(bool Function(T t) f); Future<bool> every(bool Function(T t) f); Future<R> fold<R>(R r, R Function(R r, T t) f); Future<T> reduce(T Function(T a, T b) f); Future<R> drain<R>([R r]); Stream<T> take(int i); Stream<T> skip(int i); Stream<T> takeWhile(bool Function(T t) f); Stream<T> skipWhile(bool Function(T t) f); Stream<T> handleError(Function f, {Function test}); Stream<T> timeout(Duration d, {Function onTimeout}); Stream<T> distinct([bool Function(T a, T b) f]); Stream<T> asBroadcastStream({Function onListen, Function onCancel}); Stream<R> cast<R>(); bool get isBroadcast; Future<T> firstWhere(bool Function(T t) f, {T Function() orElse}); Future<T> lastWhere(bool Function(T t) f, {T Function() orElse}); Future<T> singleWhere(bool Function(T t) f, {T Function() orElse}); Future<T> elementAt(int i); static Stream<R> value<R>(R r); static Stream<R> error<R>(Object o, [StackTrace s]); static Stream<R> fromIterable<R>(Iterable<R> l); static Stream<R> fromFuture<R>(Future<R> f); static Stream<R> fromFutures<R>(Iterable<Future<R>> f); static Stream<R> periodic<R>(Duration d, [R Function(int i) f]); static Stream<R> empty<R>(); static Stream<R> multi<R>(Function f); static Stream<R> eventTransformed<R>(Stream s, Function f); }
abstract class StreamSubscription<T> { Future cancel(); void pause([Future f]); void resume(); bool get isPaused; void onData(void Function(T t) f); void onError(Function f); void onDone(void Function() f); Future<R> asFuture<R>([R r]); }
abstract class StreamConsumer<T> { Future addStream(Stream<T> s); Future close(); }
abstract class EventSink<T> extends Sink<T> { void addError(Object o, [StackTrace s]); }
abstract class StreamSink<T> extends EventSink<T> implements StreamConsumer<T> { Future close(); Future get done; }
abstract class StreamController<T> extends StreamSink<T> { StreamController({void Function() onListen, void Function() onPause, void Function() onResume, Object Function() onCancel, bool sync}); static StreamController<R> broadcast<R>({void Function() onListen, void Function() onCancel, bool sync}); Stream<T> get stream; StreamSink<T> get sink; bool get isClosed; bool get isPaused; bool get hasListener; }
abstract class StreamTransformer<S, T> { Stream<T> bind(Stream<S> s); static StreamTransformer<A, B> fromHandlers<A, B>({Function handleData, Function handleError, Function handleDone}); static StreamTransformer<A, B> fromBind<A, B>(Stream<B> Function(Stream<A> s) f); }
abstract class StreamTransformerBase<S, T> extends StreamTransformer<S, T> {}
abstract class StreamIterator<T> { StreamIterator(Stream<T> s); T get current; Future<bool> moveNext(); Future cancel(); }
abstract class Timer { Timer(Duration d, void Function() f); static Timer periodic(Duration d, void Function(Timer t) f); static void run(void Function() f); void cancel(); bool get isActive; int get tick; }
abstract class Zone { static Zone get current; static Zone get root; R run<R>(R Function() f); Zone fork({Object specification, Map zoneValues}); Object operator [](Object o); void handleUncaughtError(Object o, StackTrace s); }
abstract class TimeoutException implements Exception { TimeoutException(String s, [Duration d]); }
void unawaited(Future f) {}
void scheduleMicrotask(void Function() f) {}
R runZoned<R>(R Function() f, {Map zoneValues, Object zoneSpecification}) {}
R runZonedGuarded<R>(R Function() f, void Function(Object o, StackTrace s) g, {Map zoneValues, Object zoneSpecification}) {}
abstract class Codec<S, T> { Converter<S, T> get encoder; Converter<T, S> get decoder; T encode(S s); S decode(T t); Codec<S, R> fuse<R>(Codec<T, R> c); }
abstract class Converter<S, T> extends StreamTransformerBase<S, T> { T convert(S s); Converter<S, R> fuse<R>(Converter<T, R> c); }
abstract class Encoding extends Codec<String, List<int>> { String get name; Future<String> decodeStream(Stream<List<int>> s); static Encoding getByName(String s); }
abstract class Utf8Codec extends Encoding { Utf8Codec({bool allowMalformed}); Uint8List encode(String s); String decode(List<int> l, {bool allowMalformed}); }
abstract class Latin1Codec extends Encoding { Uint8List encode(String s); String decode(List<int> l, {bool allowInvalid}); }
abstract class AsciiCodec extends Encoding { Uint8List encode(String s); String decode(List<int> l, {bool allowInvalid}); }
abstract class Base64Codec extends Codec<List<int>, String> { Uint8List decode(String s); String normalize(String s); }
abstract class JsonCodec { String encode(Object o, {Object Function(Object o) toEncodable}); dynamic decode(String s, {Function reviver}); JsonEncoder get encoder; JsonDecoder get decoder; }
abstract class JsonEncoder extends Converter<Object, String> { JsonEncoder([Function f]); static JsonEncoder withIndent(String s, [Function f]); }
abstract class JsonDecoder { dynamic convert(String s); }
abstract class Utf8Decoder extends Converter<List<int>, String> { Utf8Decoder({bool allowMalformed}); }
abstract class Utf8Encoder extends Converter<String, List<int>> {}
abstract class LineSplitter extends StreamTransformerBase<String, String> { LineSplitter(); List<String> convert(String s); static Iterable<String> split(String s, [int a, int b]); }
abstract class HtmlEscape extends Converter<String, String> { HtmlEscape([Object o]); }
Utf8Codec utf8; Latin1Codec latin1; AsciiCodec ascii; JsonCodec json; Base64Codec base64; Base64Codec base64Url; HtmlEscape htmlEscape;
String jsonEncode(Object o, {Object Function(Object o) toEncodable}) {}
dynamic jsonDecode(String s, {Function reviver}) {}
String base64Encode(List<int> l) {}
String base64UrlEncode(List<int> l) {}
Uint8List base64Decode(String s) {}
abstract class TypedData { ByteBuffer get buffer; int get lengthInBytes; int get offsetInBytes; int get elementSizeInBytes; }
abstract class ByteBuffer { Uint8List asUint8List([int a, int b]); ByteData asByteData([int a, int b]); int get lengthInBytes; }
abstract class ByteData implements TypedData { ByteData(int i); static ByteData view(ByteBuffer b, [int a, int c]); static ByteData sublistView(TypedData t, [int a, int c]); int getUint8(int i); int getUint16(int i, [Object o]); int getUint32(int i, [Object o]); int getUint64(int i, [Object o]); int getInt8(int i); int getInt16(int i, [Object o]); int getInt32(int i, [Object o]); int getInt64(int i, [Object o]); double getFloat32(int i, [Object o]); double getFloat64(int i, [Object o]); void setUint8(int i, int v); void setUint16(int i, int v, [Object o]); void setUint32(int i, int v, [Object o]); void setInt32(int i, int v, [Object o]); }
abstract class Uint8List extends List<int> implements TypedData { Uint8List(int i); static Uint8List fromList(List<int> l); static Uint8List view(ByteBuffer b, [int a, int c]); static Uint8List sublistView(TypedData t, [int a, int c]); Uint8List sublist(int a, [int b]); }
abstract class Uint16List extends List<int> implements TypedData { Uint16List(int i); static Uint16List fromList(List<int> l); }
abstract class Uint32List extends List<int> implements TypedData { Uint32List(int i); static Uint32List fromList(List<int> l); }
abstract class Int32List extends List<int> implements TypedData { Int32List(int i); static Int32List fromList(List<int> l); }
abstract class Float64List extends List<double> implements TypedData { Float64List(int i); static Float64List fromList(List<double> l); }
abstract class BytesBuilder { BytesBuilder({bool copy}); void add(List<int> l); void addByte(int i); Uint8List takeBytes(); Uint8List toBytes(); int get length; bool get isEmpty; bool get isNotEmpty; void clear(); }
abstract class Random { Random([int i]); static Random secure(); int nextInt(int i); double nextDouble(); bool nextBool(); }
T min<T>(T a, T b) {}
T max<T>(T a, T b) {}
num pow(num a, num b) {}
double sqrt(num a) {}
double log(num a) {}
double pi;
abstract class IOSink implements StreamSink<List<int>>, StringSink { Encoding encoding; Future flush(); Future close(); }
abstract class Stdout extends IOSink { bool get hasTerminal; int get terminalColumns; int get terminalLines; bool get supportsAnsiEscapes; void writeln([Object o]); }
abstract class Stdin extends Stream<List<int>> { String readLineSync({Encoding encoding, bool retainNewlines}); int readByteSync(); bool lineMode; bool echoMode; bool get hasTerminal; }
Stdout stdout; Stdout stderr; Stdin stdin; int exitCode; int pid;
void exit(int i) {}
void sleep(Duration d) {}
abstract class FileSystemEntity { String get path; Uri get uri; FileSystemEntity get absolute; Directory get parent; Future<bool> exists(); bool existsSync(); Future<FileSystemEntity> delete({bool recursive}); void deleteSync({bool recursive}); Future<FileStat> stat(); FileStat statSync(); Future<String> resolveSymbolicLinks(); String resolveSymbolicLinksSync(); static FileSystemEntityType typeSync(String s, {bool followLinks}); static Future<FileSystemEntityType> type(String s, {bool followLinks}); static bool isFileSync(String s); static bool isDirectorySync(String s); static Future<bool> isFile(String s); static Future<bool> isDirectory(String s); Stream<FileSystemEvent> watch({int events, bool recursive}); }
abstract class File implements FileSystemEntity { File(String s); static File fromUri(Uri u); File get absolute; Future<File> create({bool recursive, bool exclusive}); void createSync({bool recursive, bool exclusive}); Future<File> copy(String s); File copySync(String s); Future<File> rename(String s); File renameSync(String s); Future<int> length(); int lengthSync(); Future<DateTime> lastModified(); DateTime lastModifiedSync(); Future<String> readAsString({Encoding encoding}); String readAsStringSync({Encoding encoding}); Future<List<String>> readAsLines({Encoding encoding}); List<String> readAsLinesSync({Encoding encoding}); Future<Uint8List> readAsBytes(); Uint8List readAsBytesSync(); Future<File> writeAsString(String s, {FileMode mode, Encoding encoding, bool flush}); void writeAsStringSync(String s, {FileMode mode, Encoding encoding, bool flush}); Future<File> writeAsBytes(List<int> l, {FileMode mode, bool flush}); void writeAsBytesSync(List<int> l, {FileMode mode, bool flush}); Stream<List<int>> openRead([int a, int b]); IOSink openWrite({FileMode mode, Encoding encoding}); Future<RandomAccessFile> open({FileMode mode}); RandomAccessFile openSync({FileMode mode}); }
abstract class RandomAccessFile {}
abstract class Directory implements FileSystemEntity { Directory(String s); static Directory fromUri(Uri u); static Directory current; static Directory get systemTemp; Directory get absolute; Future<Directory> create({bool recursive}); void createSync({bool recursive}); Future<Directory> createTemp([String s]); Directory createTempSync([String s]); Stream<FileSystemEntity> list({bool recursive, bool followLinks}); List<FileSystemEntity> listSync({bool recursive, bool followLinks}); Future<Directory> rename(String s); }
abstract class Link implements FileSystemEntity { Link(String s); Future<String> target(); String targetSync(); }
abstract class FileStat { DateTime get modified; DateTime get changed; int get size; int get mode; FileSystemEntityType get type; static Future<FileStat> stat(String s); static FileStat statSync(String s); }
abstract class FileMode { static FileMode read; static FileMode write; static FileMode append; static FileMode writeOnly; }
abstract class FileSystemEntityType { static FileSystemEntityType file; static FileSystemEntityType directory; static FileSystemEntityType link; static FileSystemEntityType notFound; }
abstract class Platform { static bool get isWindows; static bool get isLinux; static bool get isMacOS; static bool get isAndroid; static bool get isIOS; static Map<String, String> get environment; static String get executable; static String get resolvedExecutable; static Uri get script; static String get pathSeparator; static String get operatingSystem; static String get version; static int get numberOfProcessors; static String get lineTerminator; static List<String> get executableArguments; static String get packageConfig; }
abstract class ProcessResult { int get exitCode; int get pid; dynamic get stdout; dynamic get stderr; }
abstract class Process { static Future<Process> start(String s, List<String> l, {String workingDirectory, Map<String, String> environment, bool includeParentEnvironment, bool runInShell, Object mode}); static Future<ProcessResult> run(String s, List<String> l, {String workingDirectory, Map<String, String> environment, bool includeParentEnvironment, bool runInShell, Encoding stdoutEncoding, Encoding stderrEncoding}); static ProcessResult runSync(String s, List<String> l, {String workingDirectory, Map<String, String> environment, bool includeParentEnvironment, bool runInShell, Encoding stdoutEncoding, Encoding stderrEncoding}); Future<int> get exitCode; Stream<List<int>> get stdout; Stream<List<int>> get stderr; IOSink get stdin; int get pid; bool kill([ProcessSignal s]); }
abstract class ProcessSignal { static ProcessSignal sigint; static ProcessSignal sigterm; static ProcessSignal sigkill; Stream<ProcessSignal> watch(); }
abstract class InternetAddress { static InternetAddress get loopbackIPv4; static InternetAddress get loopbackIPv6; static InternetAddress get anyIPv4; static InternetAddress get anyIPv6; String get address; String get host; static Future<List<InternetAddress>> lookup(String s); }
abstract class Socket extends Stream<Uint8List> implements IOSink { static Future<Socket> connect(Object o, int p, {Object sourceAddress, Duration timeout}); void destroy(); InternetAddress get address; InternetAddress get remoteAddress; int get port; int get remotePort; }
abstract class SecureSocket extends Socket {}
abstract class ServerSocket extends Stream<Socket> { static Future<ServerSocket> bind(Object o, int p, {int backlog, bool v6Only, bool shared}); int get port; InternetAddress get address; Future<ServerSocket> close(); }
abstract class SecurityContext { SecurityContext({bool withTrustedRoots}); void useCertificateChainBytes(List<int> l, {String password}); void usePrivateKeyBytes(List<int> l, {String password}); void setTrustedCertificatesBytes(List<int> l, {String password}); static SecurityContext get defaultContext; }
abstract class X509Certificate {}
abstract class HttpHeaders { String value(String s); List<String> operator [](String s); void add(String s, Object o, {bool preserveHeaderCase}); void set(String s, Object o, {bool preserveHeaderCase}); void remove(String s, Object o); void removeAll(String s); void forEach(void Function(String s, List<String> l) f); void clear(); ContentType contentType; int contentLength; DateTime date; bool chunkedTransferEncoding; String host; }
abstract class HeaderValue { String get value; Map<String, String> get parameters; static HeaderValue parse(String s, {String parameterSeparator, String valueSeparator, bool preserveBackslash}); }
abstract class ContentType implements HeaderValue { ContentType(String a, String b, {String charset, Map<String, String> parameters}); static ContentType parse(String s); static ContentType json; static ContentType text; static ContentType html; static ContentType binary; String get mimeType; String get primaryType; String get subType; String get charset; }
abstract class Cookie { Cookie(String a, String b); static Cookie fromSetCookieValue(String s); String name; String value; DateTime expires; int maxAge; String domain; String path; bool secure; bool httpOnly; }
abstract class HttpMessage { HttpHeaders get headers; }
abstract class HttpServer extends Stream<HttpRequest> { static Future<HttpServer> bind(Object o, int p, {int backlog, bool v6Only, bool shared}); static Future<HttpServer> bindSecure(Object o, int p, SecurityContext c, {int backlog, bool v6Only, bool requestClientCertificate, bool shared}); int get port; InternetAddress get address; Future close({bool force}); bool autoCompress; Duration idleTimeout; String serverHeader; HttpHeaders get defaultResponseHeaders; }
abstract class HttpRequest extends Stream<Uint8List> { HttpResponse get response; HttpHeaders get headers; Uri get uri; Uri get requestedUri; String get method; int get contentLength; bool get persistentConnection; String get protocolVersion; List<Cookie> get cookies; HttpConnectionInfo get connectionInfo; X509Certificate get certificate; HttpSession get session; }
abstract class HttpSession extends Map<Object, Object> {}
abstract class HttpConnectionInfo { InternetAddress get remoteAddress; int get remotePort; int get localPort; }
abstract class HttpResponse extends IOSink { int statusCode; String reasonPhrase; int contentLength; bool persistentConnection; bool bufferOutput; HttpHeaders get headers; List<Cookie> get cookies; Future redirect(Uri u, {int status}); Future<Socket> detachSocket({bool writeHeaders}); }
abstract class HttpClient { HttpClient({SecurityContext context}); Duration connectionTimeout; Duration idleTimeout; int maxConnectionsPerHost; bool autoUncompress; String userAgent; Function findProxy; Function badCertificateCallback; Future<HttpClientRequest> open(String a, String b, int c, String d); Future<HttpClientRequest> openUrl(String a, Uri u); Future<HttpClientRequest> get(String a, int p, String s); Future<HttpClientRequest> getUrl(Uri u); Future<HttpClientRequest> post(String a, int p, String s); Future<HttpClientRequest> postUrl(Uri u); Future<HttpClientRequest> putUrl(Uri u); Future<HttpClientRequest> deleteUrl(Uri u); Future<HttpClientRequest> headUrl(Uri u); void close({bool force}); }
abstract class HttpClientRequest extends IOSink { HttpHeaders get headers; Future<HttpClientResponse> close(); Future<HttpClientResponse> get done; bool followRedirects; int maxRedirects; int contentLength; bool persistentConnection; bool bufferOutput; String get method; Uri get uri; List<Cookie> get cookies; void abort([Object o, StackTrace s]); }
abstract class HttpClientResponse extends Stream<List<int>> { int get statusCode; String get reasonPhrase; int get contentLength; HttpHeaders get headers; bool get isRedirect; bool get persistentConnection; List<RedirectInfo> get redirects; List<Cookie> get cookies; X509Certificate get certificate; Object get compressionState; }
abstract class RedirectInfo { int get statusCode; String get method; Uri get location; }
abstract class WebSocket extends Stream<dynamic> implements StreamSink<dynamic> { static Future<WebSocket> connect(String s, {Iterable<String> protocols, Map<String, Object> headers}); int get closeCode; String get closeReason; String get protocol; int get readyState; Future close([int i, String s]); }
abstract class WebSocketTransformer { static Future<WebSocket> upgrade(HttpRequest r); static bool isUpgradeRequest(HttpRequest r); }
abstract class IOException implements Exception {}
abstract class FileSystemException implements IOException { FileSystemException([String a, String b, OSError e]); String get message; String get path; OSError get osError; }
abstract class SocketException implements IOException { SocketException(String s, {OSError osError, InternetAddress address, int port}); String get message; OSError get osError; }
abstract class HttpException implements IOException { HttpException(String s, {Uri uri}); String get message; Uri get uri; }
abstract class OSError { String get message; int get errorCode; }
abstract class GZipCodec extends Codec<List<int>, List<int>> { GZipCodec({int level}); }
GZipCodec gzip; GZipCodec zlib;
abstract class ReceivePort extends Stream<dynamic> { ReceivePort([String s]); SendPort get sendPort; void close(); }
abstract class SendPort { void send(Object o); }
abstract class Isolate { static Future<Isolate> spawn<T>(void Function(T t) f, T t, {bool paused}); static Future<R> run<R>(R Function() f, {String debugName}); static Isolate get current; static Future<Uri> resolvePackageUri(Uri u); static Future<Uri> get packageConfig; void kill({int priority}); }
extension IterableExtensions<E> on Iterable<E> { Iterable<E> get nonNulls; E get firstOrNull; E get lastOrNull; E get singleOrNull; E elementAtOrNull(int i); Iterable<(int, E)> get indexed; }
extension FutureIterable<E> on Iterable<Future<E>> { Future<List<E>> get wait; }
typedef Comparator<T> = int Function(T a, T b);
