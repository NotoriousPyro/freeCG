public class Runner {
    private static int Helper(int x) {
        return x + 1;
    }

    public static int Run(int x) {
        return MathBox.Triple(Helper(x));
    }
}
