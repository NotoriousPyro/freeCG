#import "RCTChartManager.h"
@implementation RCTChartManager
RCT_EXPORT_MODULE()
RCT_EXPORT_VIEW_PROPERTY(values, NSArray)
RCT_CUSTOM_VIEW_PROPERTY(title, NSString, RCTChart) { }
// RCT_EXPORT_VIEW_PROPERTY(commented, BOOL)
@end
