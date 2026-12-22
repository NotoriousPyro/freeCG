// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Shapes of common .NET types. They give types to expressions and are never linked.
class Object { bool Equals(object o); string ToString(); int GetHashCode(); Type GetType(); static bool ReferenceEquals(object a, object b); }
class Void {}
struct ValueType {}
interface IComparable { int CompareTo(object o); }
interface IComparable<T> { int CompareTo(T o); }
interface IEquatable<T> { bool Equals(T o); }
interface IFormattable {}
interface IFormatProvider {}
interface IDisposable { void Dispose(); }
interface IAsyncDisposable { ValueTask DisposeAsync(); }
struct Boolean : IComparable, IComparable<bool>, IEquatable<bool> { static bool Parse(string s); static bool TryParse(string s, out bool r); string ToString(); }
struct SByte : IComparable, IComparable<sbyte>, IFormattable, IEquatable<sbyte> { string ToString(string f = null, IFormatProvider p = null); }
struct Byte : IComparable, IComparable<byte>, IFormattable, IEquatable<byte> { string ToString(string f = null, IFormatProvider p = null); static byte Parse(string s); }
struct Int16 : IComparable, IComparable<short>, IFormattable, IEquatable<short> { string ToString(string f = null, IFormatProvider p = null); static short Parse(string s); }
struct UInt16 : IComparable, IComparable<ushort>, IFormattable, IEquatable<ushort> { string ToString(string f = null, IFormatProvider p = null); }
struct Int32 : IComparable, IComparable<int>, IFormattable, IEquatable<int> { static int MaxValue; static int MinValue; static int Parse(string s, IFormatProvider p = null); static bool TryParse(string s, out int r); string ToString(string f = null, IFormatProvider p = null); }
struct UInt32 : IComparable, IComparable<uint>, IFormattable, IEquatable<uint> { static uint MaxValue; string ToString(string f = null, IFormatProvider p = null); }
struct Int64 : IComparable, IComparable<long>, IFormattable, IEquatable<long> { static long MaxValue; static long MinValue; static long Parse(string s, IFormatProvider p = null); static bool TryParse(string s, out long r); string ToString(string f = null, IFormatProvider p = null); }
struct UInt64 : IComparable, IComparable<ulong>, IFormattable, IEquatable<ulong> { static ulong MaxValue; string ToString(string f = null, IFormatProvider p = null); }
struct Single : IComparable, IComparable<float>, IFormattable, IEquatable<float> { static float MaxValue; string ToString(string f = null, IFormatProvider p = null); }
struct Double : IComparable, IComparable<double>, IFormattable, IEquatable<double> { static double MaxValue; static double Parse(string s, IFormatProvider p = null); static bool TryParse(string s, out double r); static bool IsNaN(double d); string ToString(string f = null, IFormatProvider p = null); }
struct Decimal : IComparable, IComparable<decimal>, IFormattable, IEquatable<decimal> { static decimal MaxValue; static decimal Parse(string s, IFormatProvider p = null); string ToString(string f = null, IFormatProvider p = null); }
struct Char : IComparable, IComparable<char>, IEquatable<char> { static bool IsLetter(char c); static bool IsDigit(char c); static bool IsWhiteSpace(char c); static bool IsUpper(char c); static bool IsLower(char c); static bool IsLetterOrDigit(char c); static char ToUpper(char c); static char ToLower(char c); static char ToUpperInvariant(char c); static char ToLowerInvariant(char c); string ToString(); }
class String : IComparable, IComparable<string>, IEnumerable<char>, IEquatable<string> {
  static string Empty; int Length; char this[int i] { get; }
  static string Join(string s, params object[] items); static string Format(string f, params object[] items); static string Concat(params object[] items);
  static bool IsNullOrEmpty(string s); static bool IsNullOrWhiteSpace(string s); static bool Equals(string a, string b, StringComparison c = 0); static int Compare(string a, string b);
  string Substring(int a, int b = 0); string Trim(params char[] c); string TrimStart(params char[] c); string TrimEnd(params char[] c); string ToLower(); string ToUpper(); string ToLowerInvariant(); string ToUpperInvariant();
  string Replace(string a, string b, StringComparison c = 0); string Replace(char a, char b); string[] Split(params object[] c); string PadLeft(int n, char c = ' '); string PadRight(int n, char c = ' '); string Insert(int i, string s); string Remove(int i, int n = 0); string Normalize();
  bool StartsWith(string s, StringComparison c = 0); bool EndsWith(string s, StringComparison c = 0); bool Contains(string s, StringComparison c = 0); int IndexOf(string s, int i = 0); int LastIndexOf(string s); char[] ToCharArray(); string ToString(); bool Equals(string s, StringComparison c = 0); int CompareTo(string s);
}
enum StringComparison { Ordinal, OrdinalIgnoreCase, CurrentCulture, CurrentCultureIgnoreCase, InvariantCulture, InvariantCultureIgnoreCase }
class StringComparer : IEqualityComparer<string>, IComparer<string> { static StringComparer Ordinal; static StringComparer OrdinalIgnoreCase; static StringComparer InvariantCulture; static StringComparer InvariantCultureIgnoreCase; static StringComparer CurrentCulture; }
class StringBuilder { int Length; char this[int i] { get; } StringBuilder(); StringBuilder(string s); StringBuilder(int n); StringBuilder Append(object o); StringBuilder Append(char c, int n); StringBuilder Append(string s, int a, int b); StringBuilder AppendLine(string s = null); StringBuilder AppendFormat(string s, params object[] a); StringBuilder Insert(int i, object o); StringBuilder Remove(int a, int b); StringBuilder Replace(string a, string b); StringBuilder Clear(); StringBuilder AppendJoin(string s, params object[] a); string ToString(); }
class Array<T> : IList<T>, IReadOnlyList<T> { int Length; long LongLength; int Rank; T this[int i] { get; } int GetLength(int d); object Clone(); }
class Array { static T[] Empty<T>(); static int IndexOf<T>(T[] a, T v); static void Sort<T>(T[] a); static void Copy(object a, object b, int n); static bool Exists<T>(T[] a, Predicate<T> p); static T Find<T>(T[] a, Predicate<T> p); static R[] ConvertAll<T, R>(T[] a, Converter<T, R> f); static void ForEach<T>(T[] a, Action<T> f); }
class Type : MemberInfo { string FullName; string Namespace; Assembly Assembly; Type BaseType; bool IsClass; bool IsInterface; bool IsAbstract; bool IsEnum; bool IsValueType; bool IsGenericType; bool IsGenericTypeDefinition; Type[] GenericTypeArguments; Type[] GetInterfaces(); Type[] GetGenericArguments(); Type GetGenericTypeDefinition(); Type MakeGenericType(params Type[] t); bool IsAssignableFrom(Type t); bool IsSubclassOf(Type t); Type GetElementType(); MethodInfo GetMethod(string s); MethodInfo[] GetMethods(); PropertyInfo GetProperty(string s); PropertyInfo[] GetProperties(); FieldInfo GetField(string s); FieldInfo[] GetFields(); ConstructorInfo[] GetConstructors(); static Type GetType(string s); static Type[] EmptyTypes; }
class Assembly { string FullName; string Location; Type[] GetTypes(); IEnumerable<Type> ExportedTypes; IEnumerable<TypeInfo> DefinedTypes; static Assembly GetExecutingAssembly(); static Assembly GetCallingAssembly(); static Assembly GetEntryAssembly(); static Assembly Load(string s); AssemblyName GetName(); }
class TypeInfo : Type {}
class MemberInfo { string Name; Type DeclaringType; Module Module; }
class MethodBase : MemberInfo { ParameterInfo[] GetParameters(); object Invoke(object o, object[] a); bool IsStatic; bool IsPublic; }
class MethodInfo : MethodBase { Type ReturnType; MethodInfo MakeGenericMethod(params Type[] t); }
class ConstructorInfo : MethodBase {}
class PropertyInfo : MemberInfo { Type PropertyType; object GetValue(object o); void SetValue(object o, object v); }
class FieldInfo : MemberInfo { Type FieldType; object GetValue(object o); }
class ParameterInfo { string Name; Type ParameterType; int Position; }
class Attribute {}
class Exception { Exception(); Exception(string m); Exception(string m, Exception e); string Message; string StackTrace; Exception InnerException; string Source; Exception GetBaseException(); }
class SystemException : Exception {}
class ArgumentException : SystemException { string ParamName; }
class ArgumentNullException : ArgumentException { static void ThrowIfNull(object o, string n = null); }
class ArgumentOutOfRangeException : ArgumentException {}
class InvalidOperationException : SystemException {}
class NotSupportedException : SystemException {}
class NotImplementedException : SystemException {}
class ObjectDisposedException : InvalidOperationException {}
class FormatException : SystemException {}
class InvalidCastException : SystemException {}
class OperationCanceledException : SystemException { CancellationToken CancellationToken; }
class TaskCanceledException : OperationCanceledException {}
class TimeoutException : SystemException {}
class IOException : SystemException {}
class FileNotFoundException : IOException {}
class KeyNotFoundException : SystemException {}
class IndexOutOfRangeException : SystemException {}
class NullReferenceException : SystemException {}
class AggregateException : Exception { IReadOnlyList<Exception> InnerExceptions; AggregateException Flatten(); }
delegate void Action();
delegate void Action<A>(A a);
delegate void Action<A, B>(A a, B b);
delegate void Action<A, B, C>(A a, B b, C c);
delegate void Action<A, B, C, D>(A a, B b, C c, D d);
delegate void Action<A, B, C, D, E>(A a, B b, C c, D d, E e);
delegate void Action<A, B, C, D, E, F>(A a, B b, C c, D d, E e, F f);
delegate R Func<R>();
delegate R Func<A, R>(A a);
delegate R Func<A, B, R>(A a, B b);
delegate R Func<A, B, C, R>(A a, B b, C c);
delegate R Func<A, B, C, D, R>(A a, B b, C c, D d);
delegate R Func<A, B, C, D, E, R>(A a, B b, C c, D d, E e);
delegate R Func<A, B, C, D, E, F, R>(A a, B b, C c, D d, E e, F f);
delegate bool Predicate<T>(T t);
delegate int Comparison<T>(T a, T b);
delegate R Converter<T, R>(T t);
delegate void EventHandler(object sender, EventArgs e);
delegate void EventHandler<T>(object sender, T e);
class EventArgs { static EventArgs Empty; }
class Expression { Type Type; ExpressionType NodeType; }
enum ExpressionType { Lambda }
class LambdaExpression : Expression { Expression Body; IReadOnlyList<ParameterExpression> Parameters; Type ReturnType; }
class ParameterExpression : Expression { string Name; }
class MemberExpression : Expression { Expression Expression; MemberInfo Member; }
class UnaryExpression : Expression { Expression Operand; }
class Expression<T> : LambdaExpression { T Compile(); }
class Lazy<T> { Lazy(Func<T> f); Lazy(Func<T> f, bool b); T Value; bool IsValueCreated; }
class WeakReference<T> { bool TryGetTarget(out T t); }
struct Guid : IComparable, IComparable<Guid>, IEquatable<Guid> { static Guid Empty; static Guid NewGuid(); static Guid Parse(string s); string ToString(string f = null); }
struct DateTime : IComparable, IComparable<DateTime>, IFormattable, IEquatable<DateTime> { static DateTime Now; static DateTime UtcNow; static DateTime Today; static DateTime MinValue; static DateTime MaxValue; int Year; int Month; int Day; int Hour; int Minute; int Second; int Millisecond; long Ticks; DateTime Date; DateTimeKind Kind; DayOfWeek DayOfWeek; int DayOfYear; TimeSpan TimeOfDay; DateTime Add(TimeSpan t); DateTime AddDays(double d); DateTime AddHours(double d); DateTime AddMinutes(double d); DateTime AddSeconds(double d); DateTime AddMilliseconds(double d); DateTime AddMonths(int n); DateTime AddYears(int n); DateTime AddTicks(long n); TimeSpan Subtract(DateTime d); DateTime ToUniversalTime(); DateTime ToLocalTime(); string ToString(string f = null, IFormatProvider p = null); static TimeSpan operator -(DateTime a, DateTime b); static DateTime operator +(DateTime a, TimeSpan b); }
enum DateTimeKind { Unspecified, Utc, Local }
enum DayOfWeek { Sunday, Monday, Tuesday, Wednesday, Thursday, Friday, Saturday }
struct DateTimeOffset : IComparable, IComparable<DateTimeOffset>, IFormattable, IEquatable<DateTimeOffset> { static DateTimeOffset Now; static DateTimeOffset UtcNow; static DateTimeOffset MinValue; static DateTimeOffset MaxValue; DateTime DateTime; DateTime UtcDateTime; DateTime LocalDateTime; TimeSpan Offset; long Ticks; DateTimeOffset Add(TimeSpan t); DateTimeOffset AddDays(double d); DateTimeOffset AddHours(double d); DateTimeOffset AddMinutes(double d); DateTimeOffset AddSeconds(double d); DateTimeOffset AddMilliseconds(double d); DateTimeOffset ToUniversalTime(); DateTimeOffset ToLocalTime(); string ToString(string f = null, IFormatProvider p = null); static TimeSpan operator -(DateTimeOffset a, DateTimeOffset b); static DateTimeOffset operator +(DateTimeOffset a, TimeSpan b); }
struct DateOnly : IComparable, IComparable<DateOnly>, IFormattable, IEquatable<DateOnly> { int Year; int Month; int Day; static DateOnly FromDateTime(DateTime d); DateOnly AddDays(int n); string ToString(string f = null, IFormatProvider p = null); }
struct TimeOnly : IComparable, IComparable<TimeOnly>, IFormattable, IEquatable<TimeOnly> { int Hour; int Minute; static TimeOnly FromDateTime(DateTime d); string ToString(string f = null, IFormatProvider p = null); }
struct TimeSpan : IComparable, IComparable<TimeSpan>, IFormattable, IEquatable<TimeSpan> { static TimeSpan Zero; static TimeSpan MaxValue; static TimeSpan MinValue; int Days; int Hours; int Minutes; int Seconds; int Milliseconds; long Ticks; double TotalDays; double TotalHours; double TotalMinutes; double TotalSeconds; double TotalMilliseconds; static TimeSpan FromDays(double d); static TimeSpan FromHours(double d); static TimeSpan FromMinutes(double d); static TimeSpan FromSeconds(double d); static TimeSpan FromMilliseconds(double d); static TimeSpan FromTicks(long n); TimeSpan Add(TimeSpan t); TimeSpan Subtract(TimeSpan t); TimeSpan Duration(); TimeSpan Negate(); string ToString(string f = null, IFormatProvider p = null); static TimeSpan operator -(TimeSpan a, TimeSpan b); static TimeSpan operator +(TimeSpan a, TimeSpan b); static TimeSpan operator *(TimeSpan a, double b); }
class CultureInfo : IFormatProvider { CultureInfo(string s); static CultureInfo InvariantCulture; static CultureInfo CurrentCulture; static CultureInfo CurrentUICulture; static CultureInfo GetCultureInfo(string s); DateTimeFormatInfo DateTimeFormat; NumberFormatInfo NumberFormat; TextInfo TextInfo; string Name; CultureInfo Parent; string TwoLetterISOLanguageName; }
class DateTimeFormatInfo : IFormatProvider { string GetAbbreviatedDayName(DayOfWeek d); string GetDayName(DayOfWeek d); string GetMonthName(int n); string GetAbbreviatedMonthName(int n); DayOfWeek FirstDayOfWeek; }
class NumberFormatInfo : IFormatProvider {}
class TextInfo { string ToTitleCase(string s); string ToUpper(string s); string ToLower(string s); }
enum ConsoleKey { Enter }
enum ConsoleModifiers { Shift }
enum ConsoleColor { Black }
struct ConsoleKeyInfo { ConsoleKeyInfo(char c, ConsoleKey k, bool a, bool b, bool d); ConsoleKey Key; char KeyChar; ConsoleModifiers Modifiers; }
class Math { static double Sqrt(double d); static double Pow(double a, double b); static double Floor(double d); static double Ceiling(double d); static T Max<T>(T a, T b); static T Min<T>(T a, T b); static T Abs<T>(T a); static T Round<T>(T a, int n = 0); }
class Random { Random(int s = 0); int Next(int a = 0, int b = 0); double NextDouble(); float NextSingle(); long NextInt64(); long NextInt64(long a); long NextInt64(long a, long b); void NextBytes(byte[] b); static Random Shared; }
class Uri { Uri(string s); string Host; string Scheme; string AbsoluteUri; string AbsolutePath; int Port; string Query; }
class Version { Version(string s); Version(int a, int b); int Major; int Minor; int Build; }
class Console { static TextWriter Out; static TextWriter Error; static TextReader In; static void WriteLine(object o = null, params object[] a); static void Write(object o, params object[] a); static string ReadLine(); static ConsoleKeyInfo ReadKey(bool b = false); }
class Environment { static string NewLine; static string MachineName; static int ProcessorCount; static string GetEnvironmentVariable(string s); static string CurrentDirectory; static int TickCount; }
class Activator { static object CreateInstance(Type t, params object[] a); static T CreateInstance<T>(); }
class Convert { static int ToInt32(object o); static string ToString(object o); static double ToDouble(object o); static object ChangeType(object o, Type t); static string ToBase64String(byte[] b); static byte[] FromBase64String(string s); }
class BitConverter { static byte[] GetBytes(object o); }
struct Nullable<T> { T Value; bool HasValue; T GetValueOrDefault(T t = default); }
class Nullable { static Type GetUnderlyingType(Type t); }
class Enum { static Array GetValues(Type t); static T[] GetValues<T>(); static string GetName(Type t, object o); static object Parse(Type t, string s, bool b = false); static T Parse<T>(string s, bool b = false); static bool TryParse<T>(string s, out T t); static bool IsDefined(Type t, object o); }
class Stopwatch { static Stopwatch StartNew(); void Start(); void Stop(); void Restart(); void Reset(); TimeSpan Elapsed; long ElapsedMilliseconds; long ElapsedTicks; bool IsRunning; static long GetTimestamp(); }

interface IEnumerable { IEnumerator GetEnumerator(); }
interface IEnumerator { object Current; bool MoveNext(); }
interface IEnumerable<T> : IEnumerable { IEnumerator<T> GetEnumerator(); }
interface IAsyncEnumerable<T> { IAsyncEnumerator<T> GetAsyncEnumerator(CancellationToken t = default); }
interface IAsyncEnumerator<T> : IAsyncDisposable { T Current; ValueTask<bool> MoveNextAsync(); }
interface IEnumerator<T> : IEnumerator, IDisposable { T Current; }
interface IEqualityComparer<T> { bool Equals(T a, T b); int GetHashCode(T a); }
interface IComparer<T> { int Compare(T a, T b); }
class EqualityComparer<T> : IEqualityComparer<T> { static EqualityComparer<T> Default; }
class Comparer<T> : IComparer<T> { static Comparer<T> Default; }
interface ICollection : IEnumerable { int Count; }
interface ICollection<T> : IEnumerable<T> { int Count; bool IsReadOnly; void Add(T t); bool Remove(T t); void Clear(); bool Contains(T t); void CopyTo(T[] a, int i); }
interface IReadOnlyCollection<T> : IEnumerable<T> { int Count; }
interface IList : ICollection { object this[int i] { get; } int Add(object o); }
interface IList<T> : ICollection<T> { T this[int i] { get; } int IndexOf(T t); void Insert(int i, T t); void RemoveAt(int i); }
interface IReadOnlyList<T> : IReadOnlyCollection<T> { T this[int i] { get; } }
interface ISet<T> : ICollection<T> { bool Add(T t); void UnionWith(IEnumerable<T> o); bool SetEquals(IEnumerable<T> o); bool IsSubsetOf(IEnumerable<T> o); bool Overlaps(IEnumerable<T> o); }
interface IReadOnlySet<T> : IReadOnlyCollection<T> { bool Contains(T t); }
interface IDictionary { object this[object k] { get; } }
interface IDictionary<K, V> : ICollection<KeyValuePair<K, V>> { V this[K k] { get; } ICollection<K> Keys; ICollection<V> Values; void Add(K k, V v); bool ContainsKey(K k); bool Remove(K k); bool TryGetValue(K k, out V v); }
interface IReadOnlyDictionary<K, V> : IReadOnlyCollection<KeyValuePair<K, V>> { V this[K k] { get; } IEnumerable<K> Keys; IEnumerable<V> Values; bool ContainsKey(K k); bool TryGetValue(K k, out V v); }
struct KeyValuePair<K, V> { KeyValuePair(K k, V v); K Key; V Value; }
class List<T> : IList<T>, IReadOnlyList<T>, IList { List(); List(int n); List(IEnumerable<T> i); T this[int i] { get; } int Count; int Capacity; void Add(T t); void AddRange(IEnumerable<T> i); bool Remove(T t); int RemoveAll(Predicate<T> p); void RemoveAt(int i); void RemoveRange(int i, int n); void InsertRange(int i, IEnumerable<T> t); void Sort(Comparison<T> c = null); void Sort(IComparer<T> c); T Find(Predicate<T> p); List<T> FindAll(Predicate<T> p); int FindIndex(Predicate<T> p); T FindLast(Predicate<T> p); void ForEach(Action<T> a); bool Exists(Predicate<T> p); bool TrueForAll(Predicate<T> p); T[] ToArray(); ReadOnlyCollection<T> AsReadOnly(); List<T> GetRange(int a, int b); void Reverse(); List<R> ConvertAll<R>(Converter<T, R> f); int BinarySearch(T t); void EnsureCapacity(int n); }
class Dictionary<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V>, IDictionary { Dictionary(); Dictionary(int n); Dictionary(IDictionary<K, V> d); Dictionary(IEqualityComparer<K> c); V this[K k] { get; } int Count; ICollection<K> Keys; ICollection<V> Values; bool TryAdd(K k, V v); bool ContainsValue(V v); bool Remove(K k, out V v); }
class SortedDictionary<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V> { V this[K k] { get; } }
class SortedList<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V> { V this[K k] { get; } }
class ConcurrentDictionary<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V> { V this[K k] { get; } V GetOrAdd(K k, Func<K, V> f); V GetOrAdd(K k, V v); V AddOrUpdate(K k, V v, Func<K, V, V> f); V AddOrUpdate(K k, Func<K, V> a, Func<K, V, V> f); bool TryAdd(K k, V v); bool TryRemove(K k, out V v); bool TryUpdate(K k, V a, V b); bool IsEmpty; }
class ReadOnlyDictionary<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V> { ReadOnlyDictionary(IDictionary<K, V> d); V this[K k] { get; } }
class HashSet<T> : ISet<T>, IReadOnlySet<T> { HashSet(); HashSet(IEnumerable<T> i); HashSet(IEqualityComparer<T> c); int Count; bool Add(T t); int RemoveWhere(Predicate<T> p); void ExceptWith(IEnumerable<T> i); void IntersectWith(IEnumerable<T> i); bool TryGetValue(T t, out T v); }
class SortedSet<T> : ISet<T>, IReadOnlySet<T> { int Count; bool Add(T t); T Min; T Max; }
class Queue<T> : IReadOnlyCollection<T>, ICollection { int Count; void Enqueue(T t); T Dequeue(); T Peek(); bool TryDequeue(out T t); bool TryPeek(out T t); void Clear(); bool Contains(T t); T[] ToArray(); }
class Stack<T> : IReadOnlyCollection<T>, ICollection { int Count; void Push(T t); T Pop(); T Peek(); bool TryPop(out T t); bool TryPeek(out T t); void Clear(); T[] ToArray(); }
class LinkedList<T> : ICollection<T> { LinkedListNode<T> First; LinkedListNode<T> Last; LinkedListNode<T> AddLast(T t); LinkedListNode<T> AddFirst(T t); void RemoveFirst(); void RemoveLast(); }
class LinkedListNode<T> { T Value; LinkedListNode<T> Next; LinkedListNode<T> Previous; LinkedList<T> List; }
class ConcurrentQueue<T> : IReadOnlyCollection<T> { int Count; bool IsEmpty; void Enqueue(T t); bool TryDequeue(out T t); bool TryPeek(out T t); }
class ConcurrentStack<T> : IReadOnlyCollection<T> { int Count; void Push(T t); bool TryPop(out T t); bool TryPeek(out T t); }
class ConcurrentBag<T> : IReadOnlyCollection<T> { int Count; bool IsEmpty; void Add(T t); bool TryTake(out T t); }
class Collection<T> : IList<T>, IReadOnlyList<T> { T this[int i] { get; } int Count; IList<T> Items; }
class ObservableCollection<T> : Collection<T> {}
class ReadOnlyCollection<T> : IList<T>, IReadOnlyList<T> { ReadOnlyCollection(IList<T> l); T this[int i] { get; } int Count; }
class ImmutableArray { static ImmutableArray<T> Create<T>(params T[] t); }
struct ImmutableArray<T> : IList<T>, IReadOnlyList<T> { T this[int i] { get; } int Length; static ImmutableArray<T> Empty; bool IsDefault; bool IsDefaultOrEmpty; ImmutableArray<T> Add(T t); }
class ImmutableList<T> : IList<T>, IReadOnlyList<T> { T this[int i] { get; } static ImmutableList<T> Empty; ImmutableList<T> Add(T t); ImmutableList<T> AddRange(IEnumerable<T> t); ImmutableList<T> Remove(T t); }
class ImmutableDictionary<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V> { V this[K k] { get; } static ImmutableDictionary<K, V> Empty; ImmutableDictionary<K, V> Add(K k, V v); ImmutableDictionary<K, V> SetItem(K k, V v); }
class ImmutableHashSet<T> : ISet<T>, IReadOnlySet<T> { static ImmutableHashSet<T> Empty; ImmutableHashSet<T> Add(T t); }
struct Span<T> { T this[int i] { get; } int Length; Span<T> Slice(int a, int b = 0); void CopyTo(Span<T> s); T[] ToArray();  }
struct ReadOnlySpan<T> { T this[int i] { get; } int Length; bool IsEmpty; ReadOnlySpan<T> Slice(int a, int b = 0); T[] ToArray(); static implicit operator ReadOnlySpan<T>(T[] a); }
struct Memory<T> { Span<T> Span; int Length; Memory<T> Slice(int a, int b = 0); static implicit operator Memory<T>(T[] a); }
struct ReadOnlyMemory<T> { ReadOnlySpan<T> Span; int Length; ReadOnlyMemory<T> Slice(int a, int b = 0); static implicit operator ReadOnlyMemory<T>(T[] a); }
interface IGrouping<K, T> : IEnumerable<T> { K Key; }
interface ILookup<K, T> : IEnumerable<IGrouping<K, T>> { IEnumerable<T> this[K k] { get; } bool Contains(K k); int Count; }
interface IOrderedEnumerable<T> : IEnumerable<T> {}
interface IQueryable<T> : IEnumerable<T> { Expression Expression; Type ElementType; }
interface IOrderedQueryable<T> : IQueryable<T> {}

class Task : IDisposable { static Task CompletedTask; bool IsCompleted; bool IsFaulted; bool IsCanceled; bool IsCompletedSuccessfully; AggregateException Exception; TaskStatus Status; int Id;
  static Task Delay(int n, CancellationToken t = default); static Task Delay(TimeSpan n, CancellationToken t = default); static Task<T> FromResult<T>(T t); static Task FromException(Exception e); static Task<T> FromException<T>(Exception e); static Task FromCanceled(CancellationToken t); static Task<T> FromCanceled<T>(CancellationToken t);
  static Task Run(Action a, CancellationToken t = default); static Task Run(Func<Task> a, CancellationToken t = default); static Task<T> Run<T>(Func<T> a, CancellationToken t = default); static Task<T> Run<T>(Func<Task<T>> a, CancellationToken t = default);
  static Task WhenAll(params Task[] t); static Task WhenAll(IEnumerable<Task> t); static Task<T[]> WhenAll<T>(params Task<T>[] t); static Task<T[]> WhenAll<T>(IEnumerable<Task<T>> t); static Task<Task> WhenAny(params Task[] t); static Task<Task<T>> WhenAny<T>(params Task<T>[] t); static YieldAwaitable Yield();
  Task ConfigureAwait(bool b); void Wait(); bool Wait(int n); bool Wait(TimeSpan n); TaskAwaiter GetAwaiter(); Task ContinueWith(Action<Task> a); void Start(); static void WaitAll(params Task[] t); static TaskFactory Factory; }
class Task<T> : Task { T Result; Task<T> ConfigureAwait(bool b); TaskAwaiter<T> GetAwaiter(); Task ContinueWith(Action<Task<T>> a); Task<R> ContinueWith<R>(Func<Task<T>, R> a); }
struct ValueTask { ValueTask(Task t); static ValueTask CompletedTask; static ValueTask<T> FromResult<T>(T t); ValueTask ConfigureAwait(bool b); Task AsTask(); TaskAwaiter GetAwaiter(); bool IsCompleted; bool IsCompletedSuccessfully; }
struct ValueTask<T> { ValueTask(T t); ValueTask(Task<T> t); T Result; ValueTask<T> ConfigureAwait(bool b); Task<T> AsTask(); TaskAwaiter<T> GetAwaiter(); bool IsCompleted; bool IsCompletedSuccessfully; }
struct TaskAwaiter { void GetResult(); bool IsCompleted; void OnCompleted(Action a); }
struct TaskAwaiter<T> { T GetResult(); bool IsCompleted; void OnCompleted(Action a); }
class TaskCompletionSource<T> { Task<T> Task; void SetResult(T t); bool TrySetResult(T t); void SetException(Exception e); bool TrySetException(Exception e); void SetCanceled(); bool TrySetCanceled(); }
class TaskCompletionSource { Task Task; void SetResult(); bool TrySetResult(); void SetException(Exception e); }
struct CancellationToken { static CancellationToken None; bool IsCancellationRequested; bool CanBeCanceled; void ThrowIfCancellationRequested(); CancellationTokenRegistration Register(Action a); }
class CancellationTokenSource : IDisposable { CancellationTokenSource(); CancellationTokenSource(TimeSpan t); CancellationTokenSource(int n); CancellationToken Token; bool IsCancellationRequested; void Cancel(); Task CancelAsync(); void CancelAfter(TimeSpan t); static CancellationTokenSource CreateLinkedTokenSource(params CancellationToken[] t); }
class SemaphoreSlim : IDisposable { SemaphoreSlim(int a, int b = 0); Task WaitAsync(CancellationToken t = default); void Wait(CancellationToken t = default); int Release(int n = 0); int CurrentCount; }
class Interlocked { static int Increment(ref int n); static int Decrement(ref int n); static T Exchange<T>(ref T a, T b); static T CompareExchange<T>(ref T a, T b, T c); }
class Volatile { static T Read<T>(ref T t); static void Write<T>(ref T t, T v); }
class Thread { static Thread CurrentThread; static void Sleep(int n); int ManagedThreadId; string Name; void Start(); void Join(); }
class AsyncLocal<T> { T Value; }
class ThreadLocal<T> { T Value; }

class TextWriter : IDisposable { void Write(object o, params object[] a); void WriteLine(object o = null, params object[] a); Task WriteAsync(string s); Task WriteLineAsync(string s = null); void Flush(); Task FlushAsync(); IFormatProvider FormatProvider; Encoding Encoding; string NewLine; void Dispose(); void Close(); string ToString(); }
class StringWriter : TextWriter { StringWriter(); StringWriter(IFormatProvider p); StringWriter(StringBuilder b); StringBuilder GetStringBuilder(); }
class StreamWriter : TextWriter { Stream BaseStream; bool AutoFlush; }
class TextReader : IDisposable { string ReadLine(); string ReadToEnd(); Task<string> ReadToEndAsync(); Task<string> ReadLineAsync(); int Read(); int Peek(); void Dispose(); }
class StringReader : TextReader { StringReader(string s); }
class StreamReader : TextReader { Stream BaseStream; bool EndOfStream; }
class Stream : IDisposable { long Length; long Position; bool CanRead; bool CanSeek; bool CanWrite; int Read(byte[] b, int a, int n); void Write(byte[] b, int a, int n); void CopyTo(Stream s); Task CopyToAsync(Stream s); void Flush(); long Seek(long n, SeekOrigin o); void Dispose(); void Close(); ValueTask DisposeAsync(); Task FlushAsync(CancellationToken t = default); int ReadByte(); void WriteByte(byte b); void SetLength(long n); int Read(Span<byte> b); void Write(ReadOnlySpan<byte> b); Task<int> ReadAsync(byte[] b, int a, int n, CancellationToken t = default); ValueTask<int> ReadAsync(Memory<byte> b, CancellationToken t = default); Task WriteAsync(byte[] b, int a, int n, CancellationToken t = default); ValueTask WriteAsync(ReadOnlyMemory<byte> b, CancellationToken t = default); }
class MemoryStream : Stream { MemoryStream(); MemoryStream(byte[] b); byte[] ToArray(); }
class FileStream : Stream { string Name; }
class File { static bool Exists(string s); static string ReadAllText(string s); static string[] ReadAllLines(string s); static byte[] ReadAllBytes(string s); static void WriteAllText(string s, string t); static void Delete(string s); static FileStream Open(string s, FileMode m); static FileStream OpenRead(string s); static FileStream Create(string s); static StreamReader OpenText(string s); static StreamWriter CreateText(string s); static Task<string> ReadAllTextAsync(string s, CancellationToken t = default); }
class Directory { static bool Exists(string s); static string[] GetFiles(string s, string p = null); static string[] GetDirectories(string s); static string GetCurrentDirectory(); static DirectoryInfo CreateDirectory(string s); static void Delete(string s, bool r = false); }
class Path { static string Combine(params string[] s); static string GetFileName(string s); static string GetFileNameWithoutExtension(string s); static string GetExtension(string s); static string GetDirectoryName(string s); static string GetFullPath(string s); static string GetTempPath(); static string GetTempFileName(); static char DirectorySeparatorChar; static string ChangeExtension(string s, string t); static string GetRandomFileName(); static bool IsPathRooted(string s); }
class Encoding { static Encoding UTF8; static Encoding ASCII; static Encoding Unicode; static Encoding Default; byte[] GetBytes(string s); string GetString(byte[] b); }
class Regex { Regex(string s, RegexOptions o = 0); Match Match(string s); MatchCollection Matches(string s); bool IsMatch(string s); string Replace(string s, string r); static bool IsMatch(string s, string p, RegexOptions o = 0); static string Replace(string s, string p, string r, RegexOptions o = 0); static Match Match(string s, string p, RegexOptions o = 0); }
class Capture { string Value; int Index; int Length; }
class Group : Capture { bool Success; string Name; }
class Match : Group { GroupCollection Groups; Match NextMatch(); }
class GroupCollection : IReadOnlyList<Group> { Group this[object o] { get; } }
class MatchCollection : IReadOnlyList<Match> { Match this[int i] { get; } }
class Tuple { static Tuple<A> Create<A>(A a); static Tuple<A, B> Create<A, B>(A a, B b); static Tuple<A, B, C> Create<A, B, C>(A a, B b, C c); }
class Tuple<A> { Tuple(A a); A Item1; }
class Tuple<A, B> { Tuple(A a, B b); A Item1; B Item2; }
class Tuple<A, B, C> { Tuple(A a, B b, C c); A Item1; B Item2; C Item3; }
class Assert { static T Throws<T>(Action a); static T Throws<T>(Func<object> a); static T Throws<T>(string s, Action a); static Task<T> ThrowsAsync<T>(Func<Task> a); static Task<T> ThrowsAsync<T>(string s, Func<Task> a); static T ThrowsAny<T>(Action a); static T IsType<T>(object o); static T IsAssignableFrom<T>(object o); static T Single<T>(IEnumerable<T> s); static T Single<T>(IEnumerable<T> s, Predicate<T> p); static void Collection<T>(IEnumerable<T> s, params Action<T>[] a); static void All<T>(IEnumerable<T> s, Action<T> a); static void Contains<T>(IEnumerable<T> s, Predicate<T> p); static void DoesNotContain<T>(IEnumerable<T> s, Predicate<T> p); static T NotNull<T>(T o); }
class Record { static Exception Exception(Action a); static Task<Exception> ExceptionAsync(Func<Task> a); }
class WebApplication : IHost, IAsyncDisposable { static WebApplicationBuilder CreateBuilder(params string[] a); IServiceProvider Services; IConfiguration Configuration; IWebHostEnvironment Environment; ILogger Logger; }
class WebApplicationBuilder { IServiceCollection Services; ConfigurationManager Configuration; IWebHostEnvironment Environment; ILoggingBuilder Logging; WebApplication Build(); }
interface IHost : IDisposable { IServiceProvider Services { get; } }
interface IHostEnvironment { string EnvironmentName { get; } string ContentRootPath { get; } }
interface IWebHostEnvironment : IHostEnvironment { string WebRootPath { get; } }
interface ILoggingBuilder { IServiceCollection Services { get; } }
interface IConfiguration { string this[string k] { get; } IConfigurationSection GetSection(string s); }
interface IConfigurationSection : IConfiguration { string Key { get; } string Value { get; } }
class ConfigurationManager : IConfiguration {}
class JsonSerializer { static T Deserialize<T>(object s, object o = null); static string Serialize(object o, object p = null); static ValueTask<T> DeserializeAsync<T>(Stream s, object o = null, CancellationToken t = default); }
class JsonConvert { static T DeserializeObject<T>(string s, object o = null); static string SerializeObject(object o, object p = null); }
class HttpClient : IDisposable { Uri BaseAddress; TimeSpan Timeout; Task<HttpResponseMessage> GetAsync(object u, CancellationToken t = default); Task<HttpResponseMessage> PostAsync(object u, HttpContent c, CancellationToken t = default); Task<HttpResponseMessage> PutAsync(object u, HttpContent c, CancellationToken t = default); Task<HttpResponseMessage> DeleteAsync(object u, CancellationToken t = default); Task<HttpResponseMessage> SendAsync(HttpRequestMessage r, CancellationToken t = default); Task<string> GetStringAsync(object u, CancellationToken t = default); Task<Stream> GetStreamAsync(object u, CancellationToken t = default); Task<byte[]> GetByteArrayAsync(object u, CancellationToken t = default); }
class HttpRequestMessage : IDisposable { HttpContent Content; Uri RequestUri; }
class HttpResponseMessage : IDisposable { HttpContent Content; bool IsSuccessStatusCode; HttpStatusCode StatusCode; string ReasonPhrase; HttpRequestMessage RequestMessage; HttpResponseMessage EnsureSuccessStatusCode(); }
enum HttpStatusCode { OK }
class HttpContent : IDisposable { Task<string> ReadAsStringAsync(CancellationToken t = default); Task<Stream> ReadAsStreamAsync(CancellationToken t = default); Task<byte[]> ReadAsByteArrayAsync(CancellationToken t = default); }
class StringContent : HttpContent {}
interface IServiceProvider { object GetService(Type t); }
interface IServiceCollection : IList<ServiceDescriptor> {}
class ServiceCollection : IServiceCollection {}
class ServiceDescriptor { Type ServiceType; Type ImplementationType; ServiceLifetime Lifetime; object ImplementationInstance; Func<IServiceProvider, object> ImplementationFactory; }
enum ServiceLifetime { Singleton, Scoped, Transient }
class ServiceProvider : IServiceProvider, IDisposable, IAsyncDisposable {}
interface IServiceScope : IDisposable { IServiceProvider ServiceProvider { get; } }
interface IServiceScopeFactory { IServiceScope CreateScope(); }
interface IOptions<T> { T Value { get; } }
interface ILogger { void Log(LogLevel l, string s, params object[] a); bool IsEnabled(LogLevel l); IDisposable BeginScope(object o); }
interface ILogger<T> : ILogger {}
interface ILoggerFactory : IDisposable { ILogger CreateLogger(string s); }
enum LogLevel { Trace, Debug, Information, Warning, Error, Critical, None }

static class Enumerable {
  static IEnumerable<T> Empty<T>(); static IEnumerable<int> Range(int a, int n); static IEnumerable<T> Repeat<T>(T t, int n);
  static IQueryable<T> Where<T>(this IQueryable<T> s, Func<T, bool> f); static IQueryable<R> Select<T, R>(this IQueryable<T> s, Func<T, R> f); static IOrderedQueryable<T> OrderBy<T, K>(this IQueryable<T> s, Func<T, K> f); static IOrderedQueryable<T> OrderByDescending<T, K>(this IQueryable<T> s, Func<T, K> f); static IQueryable<T> Skip<T>(this IQueryable<T> s, int n); static IQueryable<T> Take<T>(this IQueryable<T> s, int n);
  static IEnumerable<T> Where<T>(this IEnumerable<T> s, Func<T, bool> f); static IEnumerable<T> Where<T>(this IEnumerable<T> s, Func<T, int, bool> f);
  static IEnumerable<R> Select<T, R>(this IEnumerable<T> s, Func<T, R> f); static IEnumerable<R> Select<T, R>(this IEnumerable<T> s, Func<T, int, R> f);
  static IEnumerable<R> SelectMany<T, R>(this IEnumerable<T> s, Func<T, IEnumerable<R>> f); static IEnumerable<R> SelectMany<T, C, R>(this IEnumerable<T> s, Func<T, IEnumerable<C>> f, Func<T, C, R> g);
  static IEnumerable<R> Cast<R>(this IEnumerable s); static IEnumerable<R> OfType<R>(this IEnumerable s);
  static T First<T>(this IEnumerable<T> s); static T First<T>(this IEnumerable<T> s, Func<T, bool> f); static T FirstOrDefault<T>(this IEnumerable<T> s); static T FirstOrDefault<T>(this IEnumerable<T> s, Func<T, bool> f);
  static T Last<T>(this IEnumerable<T> s); static T Last<T>(this IEnumerable<T> s, Func<T, bool> f); static T LastOrDefault<T>(this IEnumerable<T> s); static T LastOrDefault<T>(this IEnumerable<T> s, Func<T, bool> f);
  static T Single<T>(this IEnumerable<T> s); static T Single<T>(this IEnumerable<T> s, Func<T, bool> f); static T SingleOrDefault<T>(this IEnumerable<T> s); static T SingleOrDefault<T>(this IEnumerable<T> s, Func<T, bool> f);
  static T ElementAt<T>(this IEnumerable<T> s, int i); static T ElementAtOrDefault<T>(this IEnumerable<T> s, int i);
  static bool Any<T>(this IEnumerable<T> s); static bool Any<T>(this IEnumerable<T> s, Func<T, bool> f); static bool All<T>(this IEnumerable<T> s, Func<T, bool> f); static int Count<T>(this IEnumerable<T> s); static int Count<T>(this IEnumerable<T> s, Func<T, bool> f); static long LongCount<T>(this IEnumerable<T> s); static bool Contains<T>(this IEnumerable<T> s, T t);
  static T[] ToArray<T>(this IEnumerable<T> s); static List<T> ToList<T>(this IEnumerable<T> s); static HashSet<T> ToHashSet<T>(this IEnumerable<T> s, IEqualityComparer<T> c = null);
  static Dictionary<K, T> ToDictionary<T, K>(this IEnumerable<T> s, Func<T, K> f); static Dictionary<K, V> ToDictionary<T, K, V>(this IEnumerable<T> s, Func<T, K> f, Func<T, V> g); static ILookup<K, T> ToLookup<T, K>(this IEnumerable<T> s, Func<T, K> f);
  static IOrderedEnumerable<T> OrderBy<T, K>(this IEnumerable<T> s, Func<T, K> f, IComparer<K> c = null); static IOrderedEnumerable<T> OrderByDescending<T, K>(this IEnumerable<T> s, Func<T, K> f, IComparer<K> c = null); static IOrderedEnumerable<T> ThenBy<T, K>(this IOrderedEnumerable<T> s, Func<T, K> f); static IOrderedEnumerable<T> ThenByDescending<T, K>(this IOrderedEnumerable<T> s, Func<T, K> f);
  static IEnumerable<IGrouping<K, T>> GroupBy<T, K>(this IEnumerable<T> s, Func<T, K> f); static IEnumerable<IGrouping<K, V>> GroupBy<T, K, V>(this IEnumerable<T> s, Func<T, K> f, Func<T, V> g);
  static IEnumerable<T> Distinct<T>(this IEnumerable<T> s, IEqualityComparer<T> c = null); static IEnumerable<T> DistinctBy<T, K>(this IEnumerable<T> s, Func<T, K> f); static IEnumerable<T> Concat<T>(this IEnumerable<T> s, IEnumerable<T> o); static IEnumerable<T> Union<T>(this IEnumerable<T> s, IEnumerable<T> o); static IEnumerable<T> Except<T>(this IEnumerable<T> s, IEnumerable<T> o); static IEnumerable<T> Intersect<T>(this IEnumerable<T> s, IEnumerable<T> o);
  static IEnumerable<T> Skip<T>(this IEnumerable<T> s, int n); static IEnumerable<T> Take<T>(this IEnumerable<T> s, int n); static IEnumerable<T> SkipWhile<T>(this IEnumerable<T> s, Func<T, bool> f); static IEnumerable<T> TakeWhile<T>(this IEnumerable<T> s, Func<T, bool> f); static IEnumerable<T> Reverse<T>(this IEnumerable<T> s); static IEnumerable<T> Append<T>(this IEnumerable<T> s, T t); static IEnumerable<T> Prepend<T>(this IEnumerable<T> s, T t); static IEnumerable<T> DefaultIfEmpty<T>(this IEnumerable<T> s); static IEnumerable<T> AsEnumerable<T>(this IEnumerable<T> s); static IQueryable<T> AsQueryable<T>(this IEnumerable<T> s); static IEnumerable<T[]> Chunk<T>(this IEnumerable<T> s, int n);
  static IEnumerable<R> Zip<T, U, R>(this IEnumerable<T> s, IEnumerable<U> o, Func<T, U, R> f); static IEnumerable<(T First, U Second)> Zip<T, U>(this IEnumerable<T> s, IEnumerable<U> o); static bool SequenceEqual<T>(this IEnumerable<T> s, IEnumerable<T> o);
  static T Aggregate<T>(this IEnumerable<T> s, Func<T, T, T> f); static A Aggregate<T, A>(this IEnumerable<T> s, A a, Func<A, T, A> f); static R Max<T, R>(this IEnumerable<T> s, Func<T, R> f); static R Min<T, R>(this IEnumerable<T> s, Func<T, R> f); static T Max<T>(this IEnumerable<T> s); static T Min<T>(this IEnumerable<T> s); static R Sum<T, R>(this IEnumerable<T> s, Func<T, R> f); static T Sum<T>(this IEnumerable<T> s); static double Average<T, R>(this IEnumerable<T> s, Func<T, R> f); static T MaxBy<T, K>(this IEnumerable<T> s, Func<T, K> f); static T MinBy<T, K>(this IEnumerable<T> s, Func<T, K> f);
  static IEnumerable<R> Join<T, U, K, R>(this IEnumerable<T> s, IEnumerable<U> o, Func<T, K> f, Func<U, K> g, Func<T, U, R> h);
  static T GetCustomAttribute<T>(this MemberInfo m); static IEnumerable<T> GetCustomAttributes<T>(this MemberInfo m); static TypeInfo GetTypeInfo(this Type t); static Span<T> AsSpan<T>(this T[] a); static ReadOnlySpan<char> AsSpan(this string s); static Task<T> Unwrap<T>(this Task<Task<T>> t); static Task Unwrap(this Task<Task> t);
  static T GetService<T>(this IServiceProvider p); static T GetRequiredService<T>(this IServiceProvider p); static IEnumerable<T> GetServices<T>(this IServiceProvider p); static object GetRequiredService(this IServiceProvider p, Type t); static IServiceScope CreateScope(this IServiceProvider p); static ServiceProvider BuildServiceProvider(this IServiceCollection s, bool b = false);
  static IServiceCollection AddSingleton<T>(this IServiceCollection s); static IServiceCollection AddSingleton<T>(this IServiceCollection s, T t); static IServiceCollection AddSingleton<T>(this IServiceCollection s, Func<IServiceProvider, T> f); static IServiceCollection AddSingleton<T, I>(this IServiceCollection s); static IServiceCollection AddSingleton(this IServiceCollection s, Type a, Type b);
  static IServiceCollection AddScoped<T>(this IServiceCollection s); static IServiceCollection AddScoped<T>(this IServiceCollection s, Func<IServiceProvider, T> f); static IServiceCollection AddScoped<T, I>(this IServiceCollection s); static IServiceCollection AddScoped(this IServiceCollection s, Type a, Type b);
  static IServiceCollection AddTransient<T>(this IServiceCollection s); static IServiceCollection AddTransient<T>(this IServiceCollection s, Func<IServiceProvider, T> f); static IServiceCollection AddTransient<T, I>(this IServiceCollection s); static IServiceCollection AddTransient(this IServiceCollection s, Type a, Type b);
}
