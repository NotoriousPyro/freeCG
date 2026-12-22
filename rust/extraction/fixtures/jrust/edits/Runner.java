public class Runner {
    private static int helper(int x) {
        return x + 1;
    }

    public static int run(int x) {
        return MathBox.triple(helper(x));
    }
}
