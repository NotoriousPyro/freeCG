# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Declare what an Objective-C project uses from Apple frameworks, for oracle.py.

python baseline/clang-audit/objc_stubs.py REPO STUBS --args "CLANG ARGS" GLOB...

The frameworks are not available outside of macOS. This parses the project, reads the
errors, adds a declaration for each unknown name to STUBS/prelude.h, and repeats. A
class gets its superclass from HIERARCHY and other names become integers, so types that
only a framework knows stay open and their uses are not judged.
"""
import argparse, collections, glob, os, re, shlex, shutil
from concurrent.futures import ProcessPoolExecutor
from clang import cindex

HIERARCHY = dict(pair.split(":") for pair in """
NSMutableArray:NSArray NSMutableDictionary:NSDictionary NSMutableSet:NSSet NSMutableString:NSString NSMutableData:NSData
NSMutableURLRequest:NSURLRequest NSHTTPURLResponse:NSURLResponse NSMutableIndexSet:NSIndexSet NSMutableAttributedString:NSAttributedString
NSURLSessionDataTask:NSURLSessionTask NSURLSessionUploadTask:NSURLSessionDataTask NSURLSessionDownloadTask:NSURLSessionTask
NSView:NSResponder NSControl:NSView NSButton:NSControl NSTextField:NSControl NSImageView:NSControl NSWindow:NSResponder NSViewController:NSResponder
UIView:UIResponder UIControl:UIView UIButton:UIControl UILabel:UIView UIImageView:UIView UIScrollView:UIView UITableView:UIScrollView
UITextView:UIScrollView UITextField:UIControl UISlider:UIControl UISwitch:UIControl UIWindow:UIView UITableViewCell:UIView
UICollectionView:UIScrollView UIProgressView:UIView UIActivityIndicatorView:UIView UIRefreshControl:UIControl UIViewController:UIResponder
UITableViewController:UIViewController UINavigationController:UIViewController UIToolbar:UIView UINavigationBar:UIView""".split())
START = """
typedef signed char BOOL; typedef unsigned long NSUInteger; typedef long NSInteger; typedef double CGFloat; typedef double NSTimeInterval;
typedef unsigned long size_t; typedef unsigned short unichar;
typedef unsigned char uint8_t; typedef unsigned int uint32_t; typedef unsigned long long uint64_t; typedef int int32_t; typedef long long int64_t;
typedef __builtin_va_list va_list;
#define va_start __builtin_va_start
#define va_end __builtin_va_end
#define va_arg __builtin_va_arg
#define YES 1
#define NO 0
#define nil ((id)0)
#define NULL ((void*)0)
#define NS_ENUM(t, n) enum n : t n; enum n : t
#define NS_OPTIONS(t, n) enum n : t n; enum n : t
#define NS_ASSUME_NONNULL_BEGIN
#define NS_ASSUME_NONNULL_END
#define NS_DESIGNATED_INITIALIZER
#define NS_UNAVAILABLE
#define NS_REQUIRES_SUPER
#define NS_REQUIRES_NIL_TERMINATION
#define NS_SWIFT_NOTHROW
#define NS_SWIFT_NAME(x)
#define NS_FORMAT_FUNCTION(a, b)
#define NS_INLINE static inline
#define UIKIT_EXTERN extern
#define FOUNDATION_EXPORT extern
#define API_AVAILABLE(...)
#define API_UNAVAILABLE(...)
#define IBAction void
#define NS_AVAILABLE_IOS(...)
#define NS_CLASS_AVAILABLE_IOS(...)
#define NS_EXTENSION_UNAVAILABLE_IOS(...)
#define NS_ROOT_CLASS
#define NS_NOESCAPE
#define DEPRECATED_ATTRIBUTE
#define NS_DEPRECATED_IOS(...)
#define __IPHONE_OS_VERSION_MIN_REQUIRED 130000
#define IBOutlet
#define UI_APPEARANCE_SELECTOR
typedef struct { CGFloat x, y; } CGPoint; typedef struct { CGFloat width, height; } CGSize;
typedef struct { CGPoint origin; CGSize size; } CGRect; typedef struct { CGFloat top, left, bottom, right; } UIEdgeInsets;
typedef UIEdgeInsets NSEdgeInsets; typedef UIEdgeInsets NSDirectionalEdgeInsets; typedef struct { NSUInteger location, length; } NSRange;
CGRect CGRectMake(); CGSize CGSizeMake(); CGPoint CGPointMake(); UIEdgeInsets UIEdgeInsetsMake();
typedef struct { unsigned long state; id *itemsPtr; unsigned long *mutationsPtr; unsigned long extra[5]; } NSFastEnumerationState;
@class NSObject; typedef NSObject *dispatch_queue_t, *dispatch_group_t, *dispatch_semaphore_t, *dispatch_source_t;
typedef void (*IMP)(void); typedef void *SecCertificateRef, *SecTrustRef, *SecKeyRef; typedef long dispatch_once_t; typedef long dispatch_time_t;
void dispatch_once(dispatch_once_t *t, void (^b)(void)); void dispatch_async(dispatch_queue_t q, void (^b)(void));
void dispatch_sync(dispatch_queue_t q, void (^b)(void)); void dispatch_group_async(dispatch_group_t g, dispatch_queue_t q, void (^b)(void));
void dispatch_barrier_async(dispatch_queue_t q, void (^b)(void)); void dispatch_after(dispatch_time_t t, dispatch_queue_t q, void (^b)(void));
@class NSString, NSMethodSignature, NSInvocation;
@protocol NSObject @end
@interface NSObject <NSObject> { Class isa; }
+ (instancetype)alloc; + (instancetype)new; - (instancetype)init; + (Class)class; - (Class)class; - (instancetype)self;
- (id)copy; - (id)mutableCopy; - (BOOL)isKindOfClass:(Class)c; - (BOOL)respondsToSelector:(SEL)s; - (BOOL)isEqual:(id)o; - (NSUInteger)hash;
- (instancetype)retain; - (void)release; - (instancetype)autorelease; - (void)dealloc; - (NSString *)description;
@end
@interface NSString : NSObject @end
@interface NSArray<ObjectType> : NSObject
- (ObjectType)objectAtIndexedSubscript:(NSUInteger)i; + (instancetype)arrayWithObjects:(id const *)o count:(NSUInteger)n; - (NSUInteger)countByEnumeratingWithState:(NSFastEnumerationState *)s objects:(id *)o count:(NSUInteger)n;
@property (readonly) ObjectType firstObject; @property (readonly) ObjectType lastObject; @property (readonly) NSUInteger count;
@end
@interface NSMutableArray<ObjectType> : NSArray<ObjectType> - (void)setObject:(ObjectType)o atIndexedSubscript:(NSUInteger)i; @end
@interface NSDictionary<KeyType, ObjectType> : NSObject - (ObjectType)objectForKeyedSubscript:(KeyType)k;
+ (instancetype)dictionaryWithObjects:(id const *)o forKeys:(id const *)k count:(NSUInteger)n; @end
@interface NSMutableDictionary<KeyType, ObjectType> : NSDictionary<KeyType, ObjectType> - (void)setObject:(ObjectType)o forKeyedSubscript:(KeyType)k; @end
@interface NSSet<ObjectType> : NSObject @property (readonly) ObjectType anyObject; @end
@interface NSMutableSet<ObjectType> : NSSet<ObjectType> @end
@interface NSNumber : NSObject + (NSNumber *)numberWithInt:(int)v; + (NSNumber *)numberWithBool:(BOOL)v; + (NSNumber *)numberWithDouble:(double)v; @end
"""


def errors(job):
    repo, path, args = job
    os.chdir(repo)
    return [(d.severity, d.spelling, "%s:%s" % (d.location.file, d.location.line)) for d in cindex.Index.create().parse(path, args=args).diagnostics if d.severity >= 2]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("repo"); parser.add_argument("stubs"); parser.add_argument("globs", nargs="+")
    parser.add_argument("--args", default=""); parser.add_argument("--rounds", type=int, default=25)
    a = parser.parse_args()
    repo, stubs = os.path.realpath(a.repo), os.path.abspath(a.stubs)
    shutil.rmtree(stubs, ignore_errors=True)
    os.makedirs(stubs)
    files = sorted({f for g in a.globs for f in glob.glob(g, root_dir=repo, recursive=True)})
    source = "\n".join(open(os.path.join(repo, f), encoding="utf8", errors="replace").read() for f in glob.glob("**/*.[mh]", root_dir=repo, recursive=True))
    own = set(re.findall(r"@interface\s+(\w+)\s*(?:<[^>]*>)?\s*:", source))
    flags = shlex.split(a.args) + ["-include", stubs + "/prelude.h", "-isystem", stubs]
    classes, protocols, others, members = {}, set(), {}, collections.defaultdict(set)
    values = {"NSUInteger"}  # types that are no classes

    def base(name):
        return HIERARCHY.get(name, "NSObject")

    def add_class(name):
        if name not in ("id", "Class", "SEL") and name not in classes and name not in own and f"@interface {name} " not in START and f"@interface {name}<" not in START:
            if base(name) != "NSObject":
                add_class(base(name))
            classes[name] = base(name)
            others.pop(name, None)

    with ProcessPoolExecutor(8) as pool:
        for round in range(a.rounds):
            text = START + "".join(f"@protocol {p} @end\n" for p in sorted(protocols))
            text += "".join(f"{line}\n" for line in others.values())
            text += "".join(f"@interface {c} : {b} @end\n" for c, b in classes.items())
            for c, names in sorted(members.items()):
                text += f"@interface {c} (Stub)\n" + "".join(f"@property {'(class) ' if s else ''}id {p};\n" for p, s in sorted(names)) + "@end\n"
            with open(stubs + "/prelude.h", "w", encoding="utf8", newline="\n") as f:
                f.write(text)
            before = (len(classes), len(protocols), len(others), sum(map(len, members.values())))
            found, headers = collections.Counter(), 0
            for list_ in pool.map(errors, [(repo, f, flags) for f in files]):
                found.update(list_)
            for severity, message, _ in found:
                names = re.findall(r"'([^']*)'", message)
                if "file not found" in message:
                    path = os.path.join(stubs, names[0])
                    os.makedirs(os.path.dirname(path), exist_ok=True)
                    open(path, "a").close()
                    headers += 1
                elif re.search(r"cannot find protocol|no type or protocol named", message):
                    protocols.add(names[0])
                elif re.search(r"cannot find interface|forward (class|declaration)|unknown receiver", message):
                    add_class(names[0].rstrip(" *"))
                elif re.search(r"unknown type name|undeclared identifier|undeclared function|undefined identifier|implicit", message) and names and re.fullmatch(r"\w+", names[0]):
                    name = names[0]
                    if name in own | values or name in ("id", "instancetype"):
                        continue
                    if re.search(rf"\b{name}\s*(?:<[^;(){{}}]*>\s*)?\*|\[{name}\s|@interface\s+\w+\s*:\s*{name}\b|\b{name}\.(?:alloc|new)\b", source) and name[0].isupper():
                        add_class(name)
                    elif "unknown type" in message:
                        others.setdefault(name, f"typedef {'void *' if name.endswith('Ref') else 'long '}{name};")
                    elif re.search(rf"\b{name}\s*\(", source):
                        others.setdefault(name, f"id {name}();")
                    else:
                        others.setdefault(name, "" if name.startswith("TARGET") else f"extern id {name};" if re.search("(Key|Notification|Domain|Name|Identifier)$", name)
                                          else f"enum {{ {name} = 1 }};")
                elif "unexpected interface name" in message and names[0] in classes:
                    del classes[names[0]]
                    values.add(names[0])
                    others[names[0]] = f"enum {{ {names[0]} = 1 }};"
                elif "interface type" in message and "cannot be" in message and names and names[0] in classes:
                    del classes[names[0]]
                    values.add(names[0])
                    others[names[0]] = f"typedef long {names[0]};"
                elif re.search(r"property .* not found on object of type", message):
                    kind = next(w for w in re.findall(r"\w+", names[-1]) if not w.startswith("__"))
                    if kind not in own and kind not in ("id", "Class"):
                        members[kind].add((names[0], not names[-1].endswith("*")))
            after = (len(classes), len(protocols), len(others), sum(map(len, members.values())))
            if before == after and not headers:
                break
    left = collections.Counter()
    where = {}
    for (severity, message, at), n in found.items():
        if severity >= 3:
            left[message] += n
            where[message] = at
    print(round, "rounds,", after, "stubs,", sum(left.values()), "errors left")
    for message, n in left.most_common(15):
        print(" ", n, message[:110], where[message])


if __name__ == "__main__":
    main()
