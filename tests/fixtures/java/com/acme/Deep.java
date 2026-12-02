package com.acme;

public class Deep {
    static int down(int n, int[] big) {
        if (n == 0) {
            return big[0];
        }
        return down(n - 1, big);
    }

    public static void main(String[] args) throws Exception {
        int[] big = new int[1000];
        for (int i = 0; i < big.length; i++) {
            big[i] = i * 2;
        }
        while (true) {
            down(60, big);
            Thread.sleep(100);
        }
    }
}
