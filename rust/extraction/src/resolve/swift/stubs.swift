// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// The part of the Swift standard library and Foundation that gives types to common
// expressions. Collections are classes here, because they have type arguments.
class Any {}
class AnyObject {}
class Void {}
class Never {}
struct Metatype<T> {}
protocol Equatable {}
protocol Hashable: Equatable {}
protocol Comparable: Equatable {}
protocol Encodable {}
protocol Decodable {}
protocol Codable: Encodable, Decodable {}
protocol Sendable {}
protocol Error: Sendable { var localizedDescription: String { get } }
protocol CustomStringConvertible { var description: String { get } }
protocol CustomDebugStringConvertible { var debugDescription: String { get } }
protocol LosslessStringConvertible: CustomStringConvertible {}
protocol CaseIterable {}
protocol Identifiable {}
protocol RawRepresentable {}
protocol OptionSet: RawRepresentable {}
protocol CodingKey { var stringValue: String { get }; var intValue: Int? { get } }
protocol ExpressibleByStringLiteral {}
protocol ExpressibleByStringInterpolation: ExpressibleByStringLiteral {}
protocol ExpressibleByIntegerLiteral {}
protocol ExpressibleByFloatLiteral {}
protocol ExpressibleByBooleanLiteral {}
protocol ExpressibleByNilLiteral {}
protocol ExpressibleByArrayLiteral {}
protocol ExpressibleByDictionaryLiteral {}
enum Nullable<Wrapped> {
  case none, some(Wrapped)
  func map<U>(_ f: (Wrapped) throws -> U) rethrows -> U? {}
  func flatMap<U>(_ f: (Wrapped) throws -> U?) rethrows -> U? {}
  var unsafelyUnwrapped: Wrapped
}
enum Result<Success, Failure> {
  case success(Success), failure(Failure)
  init(catching: () throws -> Success) {}
  func get() throws -> Success {}
  func map<U>(_ f: (Success) -> U) -> Result<U, Failure> {}
  func flatMap<U>(_ f: (Success) -> Result<U, Failure>) -> Result<U, Failure> {}
  func mapError<E>(_ f: (Failure) -> E) -> Result<Success, E> {}
  func flatMapError<E>(_ f: (Failure) -> Result<Success, E>) -> Result<Success, E> {}
}
class IteratorProtocol<Element> { func next() -> Element? {} }
class Sequence<Element> {
  func makeIterator() -> IteratorProtocol<Element> {}
  func map<T>(_ f: (Element) throws -> T) rethrows -> [T] {}
  func filter(_ f: (Element) throws -> Bool) rethrows -> [Element] {}
  func compactMap<T>(_ f: (Element) throws -> T?) rethrows -> [T] {}
  func flatMap<T>(_ f: (Element) throws -> Sequence<T>) rethrows -> [T] {}
  func forEach(_ f: (Element) throws -> Void) rethrows {}
  func reduce<R>(_ r: R, _ f: (R, Element) throws -> R) rethrows -> R {}
  func reduce<R>(into r: R, _ f: (inout R, Element) throws -> Void) rethrows -> R {}
  func sorted() -> [Element] {}
  func sorted(by f: (Element, Element) throws -> Bool) rethrows -> [Element] {}
  func enumerated() -> [(offset: Int, element: Element)] {}
  func reversed() -> [Element] {}
  func first(where f: (Element) throws -> Bool) rethrows -> Element? {}
  func contains(_ e: Element) -> Bool {}
  func contains(where f: (Element) throws -> Bool) rethrows -> Bool {}
  func allSatisfy(_ f: (Element) throws -> Bool) rethrows -> Bool {}
  func min() -> Element? {}
  func max() -> Element? {}
  func min(by f: (Element, Element) throws -> Bool) rethrows -> Element? {}
  func max(by f: (Element, Element) throws -> Bool) rethrows -> Element? {}
  func dropFirst(_ n: Int = 1) -> ArraySlice<Element> {}
  func dropLast(_ n: Int = 1) -> ArraySlice<Element> {}
  func prefix(_ n: Int) -> ArraySlice<Element> {}
  func suffix(_ n: Int) -> ArraySlice<Element> {}
  func prefix(while f: (Element) throws -> Bool) rethrows -> ArraySlice<Element> {}
  func drop(while f: (Element) throws -> Bool) rethrows -> ArraySlice<Element> {}
  func split(separator: Element) -> [ArraySlice<Element>] {}
  func split(whereSeparator f: (Element) throws -> Bool) rethrows -> [ArraySlice<Element>] {}
  func joined() -> Element {}
  func joined(separator: String = "") -> String {}
  func elementsEqual(_ o: Sequence<Element>) -> Bool {}
  func starts(with o: Sequence<Element>) -> Bool {}
  func shuffled() -> [Element] {}
  var underestimatedCount: Int
  var lazy: Sequence<Element>
}
class AsyncSequence<Element> {
  func map<T>(_ f: (Element) async throws -> T) -> AsyncSequence<T> {}
  func filter(_ f: (Element) async throws -> Bool) -> AsyncSequence<Element> {}
  func compactMap<T>(_ f: (Element) async throws -> T?) -> AsyncSequence<T> {}
}
class AsyncStream<Element>: AsyncSequence<Element> {}
class AsyncThrowingStream<Element, Failure>: AsyncSequence<Element> {}
class Collection<Element>: Sequence<Element> {
  var count: Int
  var isEmpty: Bool
  var first: Element?
  var startIndex: Int
  var endIndex: Int
  var indices: Range<Int>
  func firstIndex(of e: Element) -> Int? {}
  func firstIndex(where f: (Element) throws -> Bool) rethrows -> Int? {}
  func index(after i: Int) -> Int {}
  func index(_ i: Int, offsetBy n: Int) -> Int {}
  func randomElement() -> Element? {}
}
class BidirectionalCollection<Element>: Collection<Element> {
  var last: Element?
  func last(where f: (Element) throws -> Bool) rethrows -> Element? {}
  func lastIndex(of e: Element) -> Int? {}
  func lastIndex(where f: (Element) throws -> Bool) rethrows -> Int? {}
  func index(before i: Int) -> Int {}
}
class RandomAccessCollection<Element>: BidirectionalCollection<Element> {}
class MutableCollection<Element>: RandomAccessCollection<Element> {
  init() {}
  init(_ s: Sequence<Element>) {}
  init(repeating e: Element, count: Int) {}
  subscript(i: Int) -> Element { get {} }
  subscript(r: RangeExpression<Int>) -> ArraySlice<Element> { get {} }
  subscript(r: UnboundedRange) -> ArraySlice<Element> { get {} }
  func removeSubrange(_ r: RangeExpression<Int>) {}
  func append(_ e: Element) {}
  func append(contentsOf s: Sequence<Element>) {}
  func insert(_ e: Element, at i: Int) {}
  func remove(at i: Int) -> Element {}
  func removeFirst() -> Element {}
  func removeLast() -> Element {}
  func removeFirst(_ n: Int) {}
  func removeLast(_ n: Int) {}
  func popLast() -> Element? {}
  func popFirst() -> Element? {}
  func removeAll(keepingCapacity: Bool = false) {}
  func removeAll(where f: (Element) throws -> Bool) rethrows {}
  func sort() {}
  func sort(by f: (Element, Element) throws -> Bool) rethrows {}
  func reverse() {}
  func swapAt(_ i: Int, _ j: Int) {}
  func reserveCapacity(_ n: Int) {}
}
class Array<Element>: MutableCollection<Element> {}
class ArraySlice<Element>: MutableCollection<Element> {}
class ContiguousArray<Element>: MutableCollection<Element> {}
class Set<Element>: Collection<Element> {
  init() {}
  init(_ s: Sequence<Element>) {}
  func insert(_ e: Element) -> (inserted: Bool, memberAfterInsert: Element) {}
  func update(with e: Element) -> Element? {}
  func remove(_ e: Element) -> Element? {}
  func removeAll(keepingCapacity: Bool = false) {}
  func union(_ s: Sequence<Element>) -> Set<Element> {}
  func intersection(_ s: Sequence<Element>) -> Set<Element> {}
  func subtracting(_ s: Sequence<Element>) -> Set<Element> {}
  func symmetricDifference(_ s: Sequence<Element>) -> Set<Element> {}
  func formUnion(_ s: Sequence<Element>) {}
  func subtract(_ s: Sequence<Element>) {}
  func isSubset(of s: Sequence<Element>) -> Bool {}
  func isSuperset(of s: Sequence<Element>) -> Bool {}
  func isDisjoint(with s: Sequence<Element>) -> Bool {}
}
class Dictionary<Key, Value>: Collection<(key: Key, value: Value)> {
  init() {}
  init(uniqueKeysWithValues s: Sequence<(Key, Value)>) {}
  init(_ s: Sequence<(Key, Value)>, uniquingKeysWith f: (Value, Value) throws -> Value) rethrows {}
  init(grouping s: Sequence<Value>, by f: (Value) throws -> Key) rethrows {}
  subscript(key: Key) -> Value? { get {} }
  subscript(key: Key, default value: Value) -> Value { get {} }
  var keys: Collection<Key>
  var values: Collection<Value>
  func mapValues<T>(_ f: (Value) throws -> T) rethrows -> [Key: T] {}
  func compactMapValues<T>(_ f: (Value) throws -> T?) rethrows -> [Key: T] {}
  func filter(_ f: ((key: Key, value: Value)) throws -> Bool) rethrows -> [Key: Value] {}
  func updateValue(_ v: Value, forKey k: Key) -> Value? {}
  func removeValue(forKey k: Key) -> Value? {}
  func removeAll(keepingCapacity: Bool = false) {}
  func merging(_ o: [Key: Value], uniquingKeysWith f: (Value, Value) throws -> Value) rethrows -> [Key: Value] {}
  func merge(_ o: [Key: Value], uniquingKeysWith f: (Value, Value) throws -> Value) rethrows {}
}
class RangeExpression<Bound> { func contains(_ e: Bound) -> Bool {} }
class PartialRange<Bound>: RangeExpression<Bound> {}
class UnboundedRange {}
class Range<Bound>: RandomAccessCollection<Bound>, RangeExpression<Bound> { var lowerBound: Bound; var upperBound: Bound }
typealias ClosedRange = Range
struct Bool: Hashable, Codable, CustomStringConvertible { init(_ s: String) {}; func toggle() {} }
struct Int: Hashable, Comparable, Codable, CustomStringConvertible, CodingKeyRepresentable {
  init(_ v: Any) {}
  init(_ s: String, radix: Int) {}
  static var max: Int
  static var min: Int
  static var zero: Int
  func advanced(by n: Int) -> Int {}
  func isMultiple(of n: Int) -> Bool {}
}
struct Int8: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: Int8; static var min: Int8 }
struct Int16: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: Int16; static var min: Int16 }
struct Int32: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: Int32; static var min: Int32 }
struct Int64: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: Int64; static var min: Int64 }
struct UInt: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: UInt; static var min: UInt }
struct UInt8: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: UInt8; static var min: UInt8 }
struct UInt16: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: UInt16; static var min: UInt16 }
struct UInt32: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: UInt32; static var min: UInt32 }
struct UInt64: Hashable, Comparable, Codable { init(_ v: Any) {}; static var max: UInt64; static var min: UInt64 }
struct Double: Hashable, Comparable, Codable, CustomStringConvertible {
  init(_ v: Any) {}
  static var infinity: Double
  static var nan: Double
  static var pi: Double
  func rounded() -> Double {}
}
struct Float: Hashable, Comparable, Codable { init(_ v: Any) {}; func rounded() -> Float {} }
struct CGFloat: Hashable, Comparable, Codable { init(_ v: Any) {} }
struct Decimal: Hashable, Comparable, Codable { init(_ v: Any) {} }
typealias TimeInterval = Double
struct Character: Hashable, Comparable {
  init(_ s: String) {}
  var isLetter: Bool
  var isNumber: Bool
  var isWhitespace: Bool
  var isNewline: Bool
  var isUppercase: Bool
  var isLowercase: Bool
  func uppercased() -> String {}
  func lowercased() -> String {}
}
class StringProtocol: Collection<Character> {}
class String: StringProtocol, Hashable, Comparable, Codable, CustomStringConvertible {
  init() {}
  init(_ v: Any) {}
  init(describing v: Any) {}
  init(reflecting v: Any) {}
  init(repeating s: String, count: Int) {}
  init(data: Data, encoding: Encoding) {}
  init(decoding s: Sequence<UInt8>, as t: Any) {}
  init(format: String, _ a: Any...) {}
  init(contentsOfFile: String) {}
  struct Encoding { static var utf8: Encoding; static var ascii: Encoding; static var utf16: Encoding }
  struct Index: Comparable {}
  var last: Character?
  var utf8: Collection<UInt8>
  var utf16: Collection<UInt16>
  var unicodeScalars: Collection<UInt32>
  var hash: Int
  var capitalized: String
  var startIndex: Index
  var endIndex: Index
  func index(after i: Index) -> Index {}
  func index(before i: Index) -> Index {}
  func index(_ i: Index, offsetBy n: Int) -> Index {}
  func firstIndex(of e: Character) -> Index? {}
  func firstIndex(where f: (Character) throws -> Bool) rethrows -> Index? {}
  func lastIndex(of e: Character) -> Index? {}
  subscript(i: Index) -> Character { get {} }
  subscript(r: RangeExpression<Index>) -> Substring { get {} }
  subscript(r: UnboundedRange) -> Substring { get {} }
  func uppercased() -> String {}
  func lowercased() -> String {}
  func hasPrefix(_ s: String) -> Bool {}
  func hasSuffix(_ s: String) -> Bool {}
  func append(_ s: String) {}
  func append(contentsOf s: String) {}
  func replacingOccurrences(of a: String, with b: String) -> String {}
  func trimmingCharacters(in s: CharacterSet) -> String {}
  func components(separatedBy s: String) -> [String] {}
  func data(using e: Encoding) -> Data? {}
  func contains(_ s: String) -> Bool {}
  func split(separator: Character) -> [Substring] {}
  func range(of s: String) -> Range<Index>? {}
  func removeLast() -> Character {}
  func removeFirst() -> Character {}
  func dropFirst(_ n: Int = 1) -> Substring {}
  func dropLast(_ n: Int = 1) -> Substring {}
  func prefix(_ n: Int) -> Substring {}
  func suffix(_ n: Int) -> Substring {}
  func prefix(while f: (Character) throws -> Bool) rethrows -> Substring {}
  func filter(_ f: (Character) throws -> Bool) rethrows -> String {}
}
class Substring: String {}
struct StaticString: CustomStringConvertible {}
struct CharacterSet { static var whitespaces: CharacterSet; static var whitespacesAndNewlines: CharacterSet; static var newlines: CharacterSet }
class Data: MutableCollection<UInt8>, Hashable, Codable {
  init() {}
  init(_ s: Any) {}
  init(count: Int) {}
  init(contentsOf: URL) {}
  init(base64Encoded: String) {}
  func base64EncodedString() -> String {}
  func write(to u: URL) {}
}
struct Date: Hashable, Comparable, Codable {
  init() {}
  init(timeIntervalSince1970: Double) {}
  init(timeIntervalSinceNow: Double) {}
  static var now: Date
  var timeIntervalSince1970: Double
  var timeIntervalSinceNow: Double
  func timeIntervalSince(_ d: Date) -> Double {}
  func addingTimeInterval(_ t: Double) -> Date {}
}
struct URL: Hashable, Codable, CustomStringConvertible {
  init(string: String) {}
  init(fileURLWithPath: String) {}
  init(fileURLWithPath: String, isDirectory: Bool) {}
  init(string: String, relativeTo: URL?) {}
  var path: String
  var absoluteString: String
  var absoluteURL: URL
  var lastPathComponent: String
  var pathComponents: [String]
  var pathExtension: String
  var host: String?
  var scheme: String?
  var query: String?
  var port: Int?
  func appendingPathComponent(_ s: String) -> URL {}
  func appendingPathComponent(_ s: String, isDirectory: Bool) -> URL {}
  func appendingPathExtension(_ s: String) -> URL {}
  func deletingLastPathComponent() -> URL {}
  func deletingPathExtension() -> URL {}
}
struct UUID: Hashable, Codable { init() {}; init(uuidString: String) {}; var uuidString: String }
class Mirror { init(reflecting v: Any) {}; var children: Collection<(label: String?, value: Any)> }
func print(_ v: Any..., separator: String = "", terminator: String = "") {}
func debugPrint(_ v: Any..., separator: String = "", terminator: String = "") {}
func fatalError(_ s: String = "") -> Never {}
func precondition(_ b: Bool, _ s: String = "") {}
func preconditionFailure(_ s: String = "") -> Never {}
func assert(_ b: Bool, _ s: String = "") {}
func assertionFailure(_ s: String = "") {}
func zip<A, B>(_ a: Sequence<A>, _ b: Sequence<B>) -> [(A, B)] {}
func min<T>(_ a: T, _ b: T) -> T {}
func max<T>(_ a: T, _ b: T) -> T {}
func abs<T>(_ a: T) -> T {}
func withExtendedLifetime<T, R>(_ x: T, _ f: () throws -> R) rethrows -> R {}
