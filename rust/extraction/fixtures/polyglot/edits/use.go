package polyglot

func helper(x int) int {
	return x + 10
}

func Run(x int) int {
	return Triple(helper(x))
}
