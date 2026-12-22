#import "RNThing.h"
@implementation RNThing
RCT_EXPORT_MODULE()
RCT_EXPORT_METHOD(pingDevice:(RCTResponseSenderBlock)cb) {}
RCT_REMAP_METHOD(currentPosition, locateWith:(BOOL)precise) {}
RCT_EXPORT_METHOD(clear) {}
// RCT_EXPORT_METHOD(commentedOut) {}
- (void)helper { }
@end
