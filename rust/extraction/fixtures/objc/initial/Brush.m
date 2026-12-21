#import "Brush.h"
@implementation Brush
- (int)shade:(int)n amount:(int)amount { return n - amount; }
- (int)tint:(int)n amount:(int)amount { return n + amount; }
@end
