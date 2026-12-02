// The language matrix's Objective-C program (tests/language_matrix.rs):
// every Objective-C concept the debugger must show, declared before the STOP
// line; what each must look like is concepts.json next to this file.
#import <Foundation/Foundation.h>

@interface Order : NSObject
@property int orderId;
@property (copy) NSString *customer;
@end

@implementation Order
- (NSString *)description {
    return [NSString stringWithFormat:@"Order(%d, %@)", self.orderId, self.customer];
}
@end

typedef NS_ENUM(NSInteger, Status) { StatusNew, StatusPaid };

static int total(NSArray<NSNumber *> *items) {
    int sum = 0; // INTO
    for (NSUInteger i = 0; i < items.count; i++) {
        sum += items[i].intValue; // LOOP
    }
    return sum;
}

int main(void) {
    @autoreleasepool {
        int count = 3;
        double price = 12.5;
        BOOL vip = YES;
        NSString *name = @"VIP-7";
        NSString *nickname = nil;
        NSArray<NSNumber *> *items = @[ @10, @20, @30 ];
        NSMutableArray *list = [NSMutableArray arrayWithArray:@[ @"a", @"b" ]];
        NSDictionary *prices = @{ @"tea" : @4 };
        NSSet *roles = [NSSet setWithArray:@[ @"admin", @"dev" ]];
        Order *order = [Order new];
        order.orderId = 7;
        order.customer = @"ann";
        Status status = StatusPaid;
        int nums[3] = {4, 5, 6};
        int (^square)(int) = ^(int x) { return x * x; };
        NSLog(@"start"); // STOP
        int t = total(items); // CALL
        NSLog(@"%@ %d %d %f %d %@ %@ %@ %@ %@ %@ %ld %d %d", name, t, count, price, vip, nickname, items, list, prices, roles, order, (long)status, nums[0], square(2)); // AFTER
    }
    return 0;
}
