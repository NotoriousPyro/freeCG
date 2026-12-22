package store

type Store struct{}

func New() *Store { return &Store{} }

func (s *Store) Put(key string, value any) {}

func (s *Store) Get(key string, value any) {}

func ListItems() {}
