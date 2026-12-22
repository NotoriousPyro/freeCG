#import "RNThing.h"
@implementation RNThing
RCT_EXPORT_MODULE()
RCT_REMAP_METHOD(currentPosition, locateWith:(BOOL)precise) {}
@end
