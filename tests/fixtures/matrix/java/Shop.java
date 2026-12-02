import java.time.LocalDate;
import java.util.*;

/**
 * The language matrix's Java program (tests/language_matrix.rs): every Java
 * concept the debugger must show, declared before the STOP line; the list of
 * what each must look like is concepts.json next to this file.
 */
public class Shop {
    record Order(int id, String customer) {}

    enum Status { NEW, PAID }

    static class Address {
        String city = "Hanoi";
        int zip = 10000;
    }

    static int total(List<Integer> items) {
        int sum = 0; // INTO
        for (int i = 0; i < items.size(); i++) {
            sum += items.get(i); // LOOP
        }
        return sum;
    }

    public static void main(String[] args) {
        int count = 3;
        long big = 9_000_000_000L;
        double price = 12.5;
        char grade = 'A';
        boolean vip = true;
        String name = "VIP-7";
        String none = null;
        int[] nums = {4, 5, 6};
        String[] tags = {"vip", "new"};
        List<Integer> items = new ArrayList<>(List.of(10, 20, 30));
        Set<String> roles = new TreeSet<>(Set.of("admin", "dev"));
        Map<String, Integer> prices = new HashMap<>(Map.of("tea", 4));
        Order order = new Order(7, "ann");
        List<Order> orders = List.of(order, new Order(8, "bob"));
        Status status = Status.PAID;
        Optional<String> coupon = Optional.of("SAVE10");
        Optional<String> noCoupon = Optional.empty();
        Address home = new Address();
        LocalDate day = LocalDate.of(2026, 12, 1);
        Runnable task = () -> System.out.println("task");
        System.out.println("start"); // STOP
        int t = total(items); // CALL
        System.out.println(name + t + count + big + price + grade + vip + none + nums.length + tags.length
            + roles + prices + orders + status + coupon + noCoupon + home.city + day); // AFTER
        task.run();
    }
}
